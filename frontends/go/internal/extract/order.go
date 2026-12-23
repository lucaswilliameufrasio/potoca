package extract

import (
	"encoding/json"
	"fmt"
	"go/ast"
	"go/token"
	"go/types"
	"maps"
	"slices"
	"strings"

	"golang.org/x/tools/go/packages"
	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// Go orders the calls of a statement, but not the reads of variables relative
// to those calls: `x + f()` may read x before or after f changes it. SSA form
// has picked one order and the compiler may pick the other, so a statement
// whose result depends on the choice is reported (ADR 0011).

// location is a set of variables: everything below path in base.
type location struct {
	// base is "" for the receiver, "local:<id>", "slice:<elem>" and
	// "map:<type>" for the arrays and maps of a type, or "?" when unknown.
	base string
	// path holds field names, up to the first index.
	path []string
}

const unknownBase = "?"

func (l location) shared() bool { return !strings.HasPrefix(l.base, "local:") }

func (l location) overlaps(m location) bool {
	if l.base == unknownBase || m.base == unknownBase {
		return true
	}
	if l.base != m.base {
		// A type that could not be named may be any type.
		anyOf := func(a, b string) bool {
			return (a == "slice:" || a == "map:") && strings.HasPrefix(b, a)
		}
		return anyOf(l.base, m.base) || anyOf(m.base, l.base)
	}
	n := min(len(l.path), len(m.path))
	return slices.Equal(l.path[:n], m.path[:n])
}

// effect is what one IR instruction does that a read could observe.
type effect struct {
	write *location
	// mutex is locked or unlocked.
	mutex string
	// sync is set for every synchronisation, atomics and wait groups too.
	sync bool
	// ref is the slice or map register written through; fresh is the register
	// that receives a new array or map, or a view of the one in from.
	ref, fresh, from string
}

func typeKey(ty ir.Obj) string {
	if ty == nil {
		return ""
	}
	b, err := json.Marshal(ty)
	if err != nil {
		return ""
	}
	return string(b)
}

// heapLocation is the contents of the slices or maps of a type.
func heapLocation(ty ir.Obj) location {
	switch ty["kind"] {
	case "slice":
		elem, _ := ty["elem"].(ir.Obj)
		return location{base: "slice:" + typeKey(elem)}
	case "map":
		return location{base: "map:" + typeKey(ty)}
	}
	return location{base: unknownBase}
}

func fieldPath(steps any) []string {
	var out []string
	path, _ := steps.([]ir.Obj)
	for _, s := range path {
		if s["step"] != "field" {
			break
		}
		out = append(out, s["name"].(string))
	}
	return out
}

// regType is the type of a register expression, or nil.
func regType(p *ir.Procedure, e ir.Obj) (string, ir.Obj) {
	if e["expr"] != "reg" {
		return "", nil
	}
	for _, r := range p.Registers {
		if r.ID == e["id"] {
			return r.ID, r.Ty
		}
	}
	return "", nil
}

func placeLocation(p *ir.Procedure, place ir.Obj) (location, string) {
	if place["place"] == "elem" {
		id, ty := regType(p, place["slice"].(ir.Obj))
		if ty == nil {
			return location{base: "slice:"}, id
		}
		return heapLocation(ty), id
	}
	return location{path: append([]string{place["field"].(string)}, fieldPath(place["path"])...)}, ""
}

func effectOf(p *ir.Procedure, ins ir.Obj) (effect, bool) {
	switch op := ins["op"]; op {
	case "store", "atomic":
		l, ref := placeLocation(p, ins["place"].(ir.Obj))
		e := effect{sync: op == "atomic", ref: ref}
		if ins["value"] != nil {
			e.write = &l
		}
		return e, true
	case "store_local":
		return effect{write: &location{base: "local:" + ins["local"].(string), path: fieldPath(ins["path"])}}, true
	case "map_set", "map_delete":
		id, ty := regType(p, ins["map"].(ir.Obj))
		l := location{base: "map:"}
		if ty != nil {
			l = heapLocation(ty)
		}
		return effect{write: &l, ref: id}, true
	case "make_slice", "make_map":
		id, _ := ins["dst"].(string)
		return effect{fresh: id}, true
	case "let":
		v := ins["value"].(ir.Obj)
		if v["expr"] == "reslice" {
			v = v["operand"].(ir.Obj)
		}
		if v["expr"] == "reg" {
			return effect{fresh: ins["dst"].(string), from: v["id"].(string)}, true
		}
	case "lock", "unlock", "lock_shared", "unlock_shared":
		return effect{mutex: ins["mutex"].(string), sync: true}, true
	case "announce_lock", "group_add", "group_wait":
		return effect{sync: true}, true
	}
	return effect{}, false
}

// callRecord is one translated call and what its body does.
type callRecord struct {
	block *ir.Block
	index int // instructions of block before the call
	first int // the call's part of procBuilder.effects
	last  int
	// locals is the number of locals before the call: later ones belong to it.
	locals int
}

// recordCall translates a call and remembers its effects.
func (t *fnTranslator) recordCall(v *ssa.Call) {
	r := callRecord{block: t.b.cur, index: len(t.b.cur.Instrs), first: len(t.b.effects), locals: len(t.b.proc.Locals)}
	t.call(&v.Call, v.Pos(), t.resultRegs(v), false)
	r.last = len(t.b.effects)
	if pos := v.Call.Pos(); pos.IsValid() {
		t.calls[pos] = append(t.calls[pos], r)
	}
}

// writes lists what the call can change that existed before it.
func (t *fnTranslator) writes(r callRecord) []location {
	fresh, old := map[string]bool{}, map[string]bool{}
	var out []location
	for _, e := range t.b.effects[r.first:r.last] {
		if e.fresh != "" {
			// A register with several definitions is new if all of them are.
			old[e.fresh] = old[e.fresh] || (e.from != "" && !fresh[e.from])
			fresh[e.fresh] = !old[e.fresh]
		}
		if e.write == nil || (e.ref != "" && fresh[e.ref]) {
			continue
		}
		if id, ok := strings.CutPrefix(e.write.base, "local:"); ok && localIndex(id) >= r.locals {
			continue
		}
		out = append(out, *e.write)
	}
	return out
}

// pendingRead is a read of shared state next to a call that synchronises. Its
// order matters only when another caller can write the location in between,
// which is known once every action is translated.
type pendingRead struct {
	proc  *ir.Procedure
	loc   location
	call  callRecord
	mutex map[string]bool // mutexes the call locks or unlocks
	note  ir.UnorderedRead
}

// orderRead is one read of a variable in the source.
type orderRead struct {
	node  ast.Expr
	loc   location
	stack []ast.Node
	// after is the expression that must be evaluated before this read: the
	// operands of an index or of a dereference.
	after ast.Expr
}

type orderCall struct {
	node    *ast.CallExpr
	stack   []ast.Node
	records []callRecord
}

// orderWalk collects the reads and calls of one unit: expressions whose
// operands Go evaluates together.
type orderWalk struct {
	t      *fnTranslator
	info   *types.Info
	fields map[token.Pos]*address
	stack  []ast.Node
	reads  []orderRead
	calls  []orderCall
}

// checkOrder looks for reads whose order relative to a call is unspecified
// and matters. It runs when the function's calls have been translated.
func (t *fnTranslator) checkOrder() {
	if len(t.calls) == 0 {
		return
	}
	var body *ast.BlockStmt
	switch s := t.fn.Syntax().(type) {
	case *ast.FuncDecl:
		body = s.Body
	case *ast.FuncLit:
		body = s.Body
	default:
		return // a wrapper: one call, whose operands are evaluated before it
	}
	pkg := t.sourcePackage()
	if pkg == nil || body == nil {
		t.unsupported("go.unsupported.evaluation-order", "the evaluation order of this function cannot be checked: its source is not available", t.fn.Pos())
		return
	}
	fields := map[token.Pos]*address{}
	for _, b := range t.fn.Blocks {
		for _, ins := range b.Instrs {
			if f, ok := ins.(*ssa.FieldAddr); ok && t.addrs[f] != nil {
				fields[f.Pos()] = t.addrs[f]
			}
		}
	}
	unit := func(visit func(w *orderWalk)) {
		w := &orderWalk{t: t, info: pkg.TypesInfo, fields: fields}
		visit(w)
		w.check()
	}
	each := func(es []ast.Expr) {
		for _, e := range es {
			unit(func(w *orderWalk) { w.read(e) })
		}
	}
	ast.Inspect(body, func(n ast.Node) bool {
		switch s := n.(type) {
		case *ast.FuncLit:
			return false // translated, and checked, where it is called
		case *ast.AssignStmt:
			unit(func(w *orderWalk) {
				for _, l := range s.Lhs {
					w.target(l)
					if s.Tok != token.ASSIGN && s.Tok != token.DEFINE {
						w.load(l) // x op= y also reads x
					}
				}
				for _, r := range s.Rhs {
					w.read(r)
				}
			})
		case *ast.IncDecStmt:
			unit(func(w *orderWalk) { w.target(s.X); w.load(s.X) })
		case *ast.ValueSpec:
			unit(func(w *orderWalk) {
				for _, v := range s.Values {
					w.read(v)
				}
			})
		case *ast.ReturnStmt:
			unit(func(w *orderWalk) {
				for _, r := range s.Results {
					w.read(r)
				}
			})
		case *ast.ExprStmt:
			each([]ast.Expr{s.X})
		case *ast.IfStmt:
			each([]ast.Expr{s.Cond})
		case *ast.ForStmt:
			if s.Cond != nil {
				each([]ast.Expr{s.Cond})
			}
		case *ast.SwitchStmt:
			// The tag is evaluated once, before any case.
			if s.Tag != nil {
				each([]ast.Expr{s.Tag})
			}
		case *ast.CaseClause:
			each(s.List) // evaluated one after the other
		case *ast.RangeStmt:
			each([]ast.Expr{s.X})
			unit(func(w *orderWalk) {
				if s.Tok == token.ASSIGN {
					for _, l := range []ast.Expr{s.Key, s.Value} {
						if l != nil {
							w.target(l)
						}
					}
				}
			})
		case *ast.DeferStmt:
			// The call itself runs later; its operands are evaluated here.
			unit(func(w *orderWalk) { w.operands(s.Call) })
		}
		return true
	})
}

// sourcePackage is the package that declares the function.
func (t *fnTranslator) sourcePackage() *packages.Package {
	fn := t.fn
	for fn.Parent() != nil {
		fn = fn.Parent()
	}
	if o := fn.Origin(); o != nil {
		fn = o
	}
	if fn.Pkg == nil {
		return nil
	}
	for _, p := range append([]*packages.Package{t.x.pkg}, t.x.prog.Deps...) {
		if p.Types == fn.Pkg.Pkg {
			return p
		}
	}
	return nil
}

func (w *orderWalk) under(n ast.Node, visit func()) {
	w.stack = append(w.stack, n)
	visit()
	w.stack = w.stack[:len(w.stack)-1]
}

func (w *orderWalk) add(e ast.Expr, locs []location, after ast.Expr) {
	for _, l := range locs {
		w.reads = append(w.reads, orderRead{node: e, loc: l, stack: slices.Clone(w.stack), after: after})
	}
}

// read visits an expression whose value is used.
func (w *orderWalk) read(e ast.Expr) {
	if tv, ok := w.info.Types[e]; ok && (tv.IsType() || tv.Value != nil) {
		return
	}
	switch e := e.(type) {
	case *ast.Ident, *ast.SelectorExpr, *ast.IndexExpr, *ast.StarExpr:
		w.target(e)
		w.load(e)
	case *ast.ParenExpr:
		w.read(e.X)
	case *ast.CallExpr:
		w.call(e)
	case *ast.BinaryExpr:
		w.under(e, func() { w.read(e.X); w.read(e.Y) })
	case *ast.UnaryExpr:
		if e.Op == token.AND {
			w.target(e.X)
		} else {
			w.read(e.X)
		}
	case *ast.SliceExpr:
		if isType[*types.Array](w.info.TypeOf(e.X)) {
			w.target(e.X)
		} else {
			w.read(e.X)
		}
		for _, i := range []ast.Expr{e.Low, e.High, e.Max} {
			if i != nil {
				w.read(i)
			}
		}
	case *ast.CompositeLit:
		_, isStruct := w.info.TypeOf(e).Underlying().(*types.Struct)
		for _, x := range e.Elts {
			if kv, ok := x.(*ast.KeyValueExpr); ok {
				if !isStruct {
					w.read(kv.Key)
				}
				x = kv.Value
			}
			w.read(x)
		}
	case *ast.TypeAssertExpr:
		w.read(e.X)
	}
}

func isType[T types.Type](t types.Type) bool {
	if t == nil {
		return false
	}
	_, ok := t.Underlying().(T)
	return ok
}

// target visits the operands of a place, without reading the place.
func (w *orderWalk) target(e ast.Expr) {
	switch e := e.(type) {
	case *ast.ParenExpr:
		w.target(e.X)
	case *ast.SelectorExpr:
		if w.info.Selections[e] == nil {
			return // a package's name
		}
		if isType[*types.Pointer](w.info.TypeOf(e.X)) {
			w.read(e.X)
		} else {
			w.target(e.X)
		}
	case *ast.IndexExpr:
		if isType[*types.Signature](w.info.TypeOf(e.X)) {
			return // an instantiated function
		}
		if isType[*types.Array](w.info.TypeOf(e.X)) {
			w.target(e.X)
		} else {
			w.read(e.X)
		}
		w.read(e.Index)
	case *ast.StarExpr:
		w.read(e.X)
	case *ast.CallExpr, *ast.CompositeLit:
		w.read(e)
	}
}

// load records the read of the place e denotes.
func (w *orderWalk) load(e ast.Expr) {
	e = ast.Unparen(e)
	var after ast.Expr
	if x, ok := e.(*ast.IndexExpr); ok && !isType[*types.Array](w.info.TypeOf(x.X)) {
		after = x // the element is read once the slice and the index are known
	}
	w.add(e, w.place(e), after)
}

// place finds the variables an expression denotes; none for a value that no
// call can change.
func (w *orderWalk) place(e ast.Expr) []location {
	switch e := ast.Unparen(e).(type) {
	case *ast.Ident:
		v, ok := w.info.ObjectOf(e).(*types.Var)
		if !ok {
			return nil
		}
		var out []location
		for _, a := range w.t.variable(v) {
			if isType[*types.Pointer](v.Type()) {
				continue // assigned once: see pointerCell
			}
			out = append(out, w.t.locationOf(a))
		}
		return out
	case *ast.SelectorExpr:
		if a := w.fields[e.Sel.Pos()]; a != nil {
			return []location{w.t.locationOf(a)}
		}
		if w.info.Selections[e] == nil {
			return nil
		}
		if isType[*types.Pointer](w.info.TypeOf(e.X)) {
			return w.pointee(e.X)
		}
		return w.place(e.X)
	case *ast.IndexExpr:
		t := w.info.TypeOf(e.X)
		if t == nil || isType[*types.Signature](t) {
			return nil
		}
		if isType[*types.Array](t) {
			return w.place(e.X)
		}
		if isType[*types.Pointer](t) {
			return w.pointee(e.X)
		}
		ty, reason := w.t.x.mapType(t)
		if reason != "" {
			return []location{{base: unknownBase}}
		}
		return []location{heapLocation(ty)}
	case *ast.StarExpr:
		return w.pointee(e.X)
	}
	return nil
}

// pointee is what a pointer expression points at.
func (w *orderWalk) pointee(e ast.Expr) []location {
	switch e := ast.Unparen(e).(type) {
	case *ast.Ident:
		if v, ok := w.info.ObjectOf(e).(*types.Var); ok {
			var out []location
			for _, a := range w.t.variable(v) {
				out = append(out, w.t.locationOf(a))
			}
			if len(out) > 0 {
				return out
			}
		}
	case *ast.UnaryExpr:
		if e.Op == token.AND {
			return w.place(e.X)
		}
	}
	return []location{{base: unknownBase}}
}

// variable finds where a variable lives. It returns nothing for a variable
// that only has SSA values: no call can change it.
func (t *fnTranslator) variable(v *types.Var) []*address {
	var out []*address
	add := func(val ssa.Value) {
		a := t.resolve(val)
		if a != nil && a.cell != nil {
			a = a.cell
		}
		if a != nil {
			out = append(out, a)
		}
	}
	for _, p := range t.fn.Params {
		if p.Object() == v {
			add(p)
		}
	}
	for _, f := range t.fn.FreeVars {
		if f.Pos() == v.Pos() && f.Name() == v.Name() {
			add(f)
		}
	}
	for _, b := range t.fn.Blocks {
		for _, ins := range b.Instrs {
			// A loop variable has one of these per iteration.
			if a, ok := ins.(*ssa.Alloc); ok && a.Pos() == v.Pos() && a.Comment == v.Name() {
				add(a)
			}
		}
	}
	return out
}

func (t *fnTranslator) locationOf(a *address) location {
	var path []string
	for _, s := range a.path {
		if s.index != nil {
			break
		}
		path = append(path, s.field)
	}
	switch {
	case a.slice != nil:
		_, ty := regType(t.b.proc, a.slice)
		if ty == nil {
			return location{base: "slice:"}
		}
		return heapLocation(ty)
	case a.local != "":
		return location{base: "local:" + a.local, path: path}
	case a.root:
		return location{}
	case a.field != "":
		return location{path: append([]string{a.field}, path...)}
	case a.mutex != "":
		return location{path: []string{a.mutex}}
	case a.group != "":
		return location{path: []string{a.group}}
	}
	return location{base: unknownBase}
}

// builtin names the builtin function a call uses, if any.
func (w *orderWalk) builtin(e *ast.CallExpr) string {
	if id, ok := ast.Unparen(e.Fun).(*ast.Ident); ok {
		if b, ok := w.info.Uses[id].(*types.Builtin); ok {
			return b.Name()
		}
	}
	return ""
}

func (w *orderWalk) call(e *ast.CallExpr) {
	if tv, ok := w.info.Types[e.Fun]; ok && tv.IsType() {
		for _, a := range e.Args {
			w.read(a) // a conversion
		}
		return
	}
	switch w.builtin(e) {
	case "", "append", "copy":
	case "len", "cap":
		// Compilers treat these as operators, not as calls.
		for _, a := range e.Args {
			w.read(a)
			if t := w.info.TypeOf(a); isType[*types.Map](t) {
				if ty, reason := w.t.x.mapType(t); reason == "" {
					w.add(e, []location{heapLocation(ty)}, a)
				}
			}
		}
		return
	default:
		for _, a := range e.Args {
			w.read(a)
		}
		return
	}
	w.under(e, func() { w.operands(e) })
	w.calls = append(w.calls, orderCall{node: e, stack: slices.Clone(w.stack), records: w.t.calls[e.Lparen]})
}

// operands visits what a call evaluates before it runs.
func (w *orderWalk) operands(e *ast.CallExpr) {
	fun := ast.Unparen(e.Fun)
	if sel, ok := fun.(*ast.SelectorExpr); ok && w.info.Selections[sel] != nil {
		s := w.info.Selections[sel]
		if s.Kind() == types.MethodVal {
			_, wantsPtr := s.Obj().Type().(*types.Signature).Recv().Type().(*types.Pointer)
			isPtr := isType[*types.Pointer](w.info.TypeOf(sel.X))
			switch {
			case isPtr && wantsPtr:
				w.read(sel.X)
			case isPtr: // (*x).m() copies *x
				w.read(sel.X)
				w.add(sel.X, w.pointee(sel.X), nil)
			case wantsPtr: // (&x).m()
				w.target(sel.X)
			default:
				w.read(sel.X)
			}
		} else {
			w.read(sel)
		}
	} else if _, ok := fun.(*ast.FuncLit); !ok && w.builtin(e) == "" {
		w.read(fun)
	}
	for _, a := range e.Args {
		w.read(a)
	}
}

func contains(stack []ast.Node, n ast.Node) bool { return slices.Contains(stack, n) }

func within(n, outer ast.Node) bool { return outer.Pos() <= n.Pos() && n.End() <= outer.End() }

// ordered reports whether Go fixes the order of the read and the call.
func ordered(r orderRead, c orderCall) bool {
	if contains(r.stack, c.node) {
		return true // an operand of the call
	}
	if r.after != nil && within(c.node, r.after) {
		return true // the call computes what is read
	}
	for _, n := range r.stack {
		switch d := n.(type) {
		case *ast.BinaryExpr:
			if d.Op != token.LAND && d.Op != token.LOR {
				continue
			}
			if contains(c.stack, d) {
				// One of them in each operand: the left one goes first.
				if within(r.node, d.X) != within(c.node, d.X) {
					return true
				}
				continue
			}
			if d.End() <= c.node.Pos() {
				return true
			}
		case *ast.CallExpr:
			// Calls run from left to right, and this one needs the read.
			if !contains(c.stack, d) && d.End() <= c.node.Pos() {
				return true
			}
		}
	}
	return false
}

func (w *orderWalk) check() {
	for _, r := range w.reads {
		for _, c := range w.calls {
			if ordered(r, c) {
				continue
			}
			w.conflict(r, c)
		}
	}
}

func (w *orderWalk) conflict(r orderRead, c orderCall) {
	t := w.t
	read, call := types.ExprString(r.node), types.ExprString(c.node.Fun)
	for _, rec := range c.records {
		for _, l := range t.writes(rec) {
			if l.overlaps(r.loc) {
				t.unsupported("go.unsupported.evaluation-order", fmt.Sprintf(
					"Go does not specify whether %s is read before or after the call to %s in the same statement, and the call can change it; read it in a statement of its own", read, call), r.node.Pos())
				return
			}
		}
		if !r.loc.shared() {
			continue
		}
		p := pendingRead{proc: t.b.proc, loc: r.loc, call: rec, mutex: map[string]bool{}}
		sync := false
		for _, e := range t.b.effects[rec.first:rec.last] {
			sync = sync || e.sync
			if e.mutex != "" {
				p.mutex[e.mutex] = true
			}
		}
		if sync {
			p.note = ir.UnorderedRead{
				Message: fmt.Sprintf("Go does not specify whether %s is read before or after the call to %s in the same statement; the call synchronises, and another caller can change %s in between; read it in a statement of its own%s", read, call, read, t.callContext()),
				Span:    t.spanOf(r.node.Pos()),
			}
			p.note.Span.Call = 0
			t.x.pending = append(t.x.pending, p)
		}
	}
}

// lockedBefore computes, for each instruction, the mutexes that are certainly
// held when it starts: true for writing, false for reading. Index len(Instrs)
// is the end of the block.
func lockedBefore(p *ir.Procedure) map[*ir.Block][]map[string]bool {
	in := map[int]map[string]bool{0: {}}
	out := map[*ir.Block][]map[string]bool{}
	work := []int{0}
	for len(work) > 0 {
		b := p.Blocks[work[0]]
		work = work[1:]
		held := in[b.ID]
		states := []map[string]bool{held}
		for _, ins := range b.Instrs {
			next := map[string]bool{}
			for m, exclusive := range held {
				next[m] = exclusive
			}
			switch ins["op"] {
			case "lock":
				next[ins["mutex"].(string)] = true
			case "lock_shared":
				next[ins["mutex"].(string)] = false
			case "unlock", "unlock_shared":
				delete(next, ins["mutex"].(string))
			case "run_defers":
				next = map[string]bool{}
			}
			held = next
			states = append(states, held)
		}
		out[b] = states
		for _, key := range []string{"target", "then_target", "else_target"} {
			to, ok := b.Term[key].(ir.Target)
			if !ok {
				continue
			}
			old, seen := in[to.Block]
			meet := map[string]bool{}
			for m, exclusive := range held {
				if before, ok := old[m]; ok || !seen {
					meet[m] = exclusive && (before || !seen)
				}
			}
			if !seen || !maps.Equal(meet, old) {
				in[to.Block] = meet
				work = append(work, to.Block)
			}
		}
	}
	return out
}

// settlePending keeps the reads that another caller can interfere with. A
// read is safe when nothing writes the location, or when every write holds,
// for writing, a mutex that the reader holds too and the call leaves alone.
func (x *extractor) settlePending() {
	if len(x.pending) == 0 {
		return
	}
	type write struct {
		loc  location
		held map[string]bool
	}
	var writes []write
	locks := map[*ir.Procedure]map[*ir.Block][]map[string]bool{}
	for _, p := range x.mod.Procedures {
		locks[p] = lockedBefore(p)
		for b, states := range locks[p] {
			for i, ins := range b.Instrs {
				if e, ok := effectOf(p, ins); ok && e.write != nil && e.write.shared() {
					writes = append(writes, write{*e.write, states[i]})
				}
			}
		}
	}
	seen := map[string]bool{}
	for _, r := range x.pending {
		states, reachable := locks[r.proc][r.call.block]
		if !reachable {
			continue
		}
		guards := map[string]bool{}
		for m := range states[r.call.index] {
			if !r.mutex[m] {
				guards[m] = true
			}
		}
		written := false
		for _, w := range writes {
			if !w.loc.overlaps(r.loc) {
				continue
			}
			written = true
			for m := range guards {
				if !w.held[m] {
					delete(guards, m)
				}
			}
		}
		key := r.proc.Name + "\x00" + fmt.Sprint(r.note)
		if written && len(guards) == 0 && !seen[key] {
			seen[key] = true
			r.proc.UnorderedReads = append(r.proc.UnorderedReads, r.note)
		}
	}
}
