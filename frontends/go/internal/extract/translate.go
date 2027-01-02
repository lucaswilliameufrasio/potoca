package extract

import (
	"fmt"
	"go/constant"
	"go/token"
	"go/types"
	"strconv"
	"unicode/utf8"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// fnTranslator translates one SSA function: the action itself, or one inlined
// call of another function. All of them write into the same procedure.
type fnTranslator struct {
	x  *extractor
	b  *procBuilder
	fn *ssa.Function
	// caller is the translator the call was made from; nil for the action.
	caller *fnTranslator
	// callID indexes proc.Calls (1-based); 0 for the action.
	callID int
	// prefix keeps the registers of inlined calls apart.
	prefix string
	// env binds parameters and captured variables.
	env map[ssa.Value]binding
	// addrs maps pointer-valued instructions to what they denote.
	addrs map[ssa.Value]*address
	regs  map[ssa.Value]string
	// panicMsgs maps MakeInterface values used only by panic to their message.
	panicMsgs map[ssa.Value]string
	// blocks maps SSA blocks to IR blocks.
	blocks  map[*ssa.BasicBlock]*ir.Block
	returns []returnSite
	lowered map[*ssa.Defer]*deferSite
	// varargs are the arguments of fmt.Errorf calls. consumed are the
	// instructions that build them, translated as part of the call.
	varargs    map[*ssa.Slice][]formatArg
	consumed   map[ssa.Instruction]bool
	iters      map[*ssa.Range]*mapIter
	deferOrder []*deferSite
	// calls records the translated calls by the position of their "(".
	calls map[token.Pos][]callRecord
}

func newTranslator(x *extractor, fn *ssa.Function, b *procBuilder) *fnTranslator {
	return &fnTranslator{
		x:         x,
		b:         b,
		fn:        fn,
		env:       map[ssa.Value]binding{},
		addrs:     map[ssa.Value]*address{},
		regs:      map[ssa.Value]string{},
		panicMsgs: map[ssa.Value]string{},
		blocks:    map[*ssa.BasicBlock]*ir.Block{},
		varargs:   map[*ssa.Slice][]formatArg{},
		consumed:  map[ssa.Instruction]bool{},
		iters:     map[*ssa.Range]*mapIter{},
		calls:     map[token.Pos][]callRecord{},
	}
}

func (x *extractor) translate(name string, obj *types.Func, fn *ssa.Function) *ir.Procedure {
	b := &procBuilder{reported: map[string]bool{}, sentinelRegs: map[string]ir.Obj{}}
	b.proc = &ir.Procedure{
		Name:      name,
		Params:    []ir.Param{},
		Results:   []ir.Obj{},
		Locals:    []ir.Local{},
		Registers: []ir.Register{},
		Blocks:    []*ir.Block{},
		Span:      x.span(obj.Pos()),
		Supported: true,
	}
	b.lastSpan = b.proc.Span
	newTranslator(x, fn, b).run()
	b.checkIterations()
	return b.proc
}

// span is the source location of pos, tagged with the inlined call.
func (t *fnTranslator) span(pos token.Pos) ir.Span {
	sp := t.x.span(pos)
	if sp.File != "" {
		sp.Call = t.callID
	}
	return sp
}

func (t *fnTranslator) unsupported(code, msg string, pos token.Pos) {
	sp := t.spanOf(pos)
	t.b.proc.Supported = false
	if t.callID != 0 {
		key := fmt.Sprintf("%s %s:%d:%d %s", code, sp.File, sp.Line, sp.Column, msg)
		if t.b.reported[key] {
			return
		}
		t.b.reported[key] = true
		msg += t.callContext()
	}
	sp.Call = 0 // the context is in the message; ids are per procedure
	t.x.diag(code, "error", msg, sp, t.b.proc.Name)
}

func (t *fnTranslator) run() {
	sig := t.fn.Signature
	if sig.Recv() == nil {
		t.unsupported("go.unsupported.receiver", "not a method", t.fn.Pos())
		return
	}
	if len(t.fn.Blocks) == 0 {
		t.unsupported("go.unsupported.body", fmt.Sprintf("method %s has no Go body", t.b.proc.Name), t.fn.Pos())
		return
	}
	t.env[t.fn.Params[0]] = binding{addr: &address{root: true}}
	taken := map[string]bool{}
	for _, p := range t.fn.Params[1:] {
		taken[p.Name()] = true
	}
	for i, p := range t.fn.Params[1:] {
		name := p.Name()
		if name == "" || name == "_" {
			name = "p" + strconv.Itoa(i)
			for taken[name] {
				name += "x"
			}
			taken[name] = true
		}
		ty, reason := t.x.mapType(p.Type())
		if reason != "" {
			t.unsupported("go.unsupported.param", fmt.Sprintf("parameter %s: %s", name, reason), p.Pos())
			ty = ir.BoolType()
		} else if ty["kind"] == "array" {
			t.unsupported("go.unsupported.param", fmt.Sprintf("parameter %s: array parameters of an action are not supported", name), p.Pos())
		} else if hasRef(ty) {
			t.unsupported("go.unsupported.param", fmt.Sprintf("parameter %s: slice and map parameters of an action are not supported yet", name), p.Pos())
		} else if r := t.x.incomplete(p.Type()); r != "" {
			t.unsupported("go.unsupported.param", fmt.Sprintf("parameter %s: %s", name, r), p.Pos())
		}
		t.env[p] = binding{expr: ir.ParamRef(name)}
		t.b.proc.Params = append(t.b.proc.Params, ir.Param{Name: name, Ty: ty})
	}
	res := sig.Results()
	for i := 0; i < res.Len(); i++ {
		ty, reason := t.x.mapType(res.At(i).Type())
		if reason != "" {
			t.unsupported("go.unsupported.result", "result: "+reason, t.fn.Pos())
			ty = ir.BoolType()
		} else if r := t.x.incomplete(res.At(i).Type()); r != "" {
			t.unsupported("go.unsupported.result", "result: "+r, t.fn.Pos())
		} else if hasRef(ty) {
			t.x.assume("go.assumption.returned-"+refKind(ty), fmt.Sprintf(
				"assumes callers of %s do not modify the %s it returns, nor read it while other calls run", t.b.proc.Name, refKind(ty)))
		}
		t.b.proc.Results = append(t.b.proc.Results, ty)
	}

	t.body()
}

// body translates the function's blocks. The entry block of an inlined
// function continues the caller's current block: entry blocks have no
// predecessors, so nothing else can jump there.
func (t *fnTranslator) body() {
	inlined := t.callID != 0
	skip := func(b *ssa.BasicBlock) bool {
		// Control reaches the recover block only through recover().
		return inlined && b == t.fn.Recover
	}
	for i, b := range t.fn.Blocks {
		switch {
		case skip(b):
		case i == 0 && inlined:
			t.blocks[b] = t.b.cur
		default:
			t.blocks[b] = t.b.newBlock()
		}
	}
	t.b.cur = t.blocks[t.fn.Blocks[0]]

	// Pass 1: addresses, locals and registers, in dominator order so that
	// every address is classified before its uses.
	for _, b := range t.fn.DomPreorder() {
		if skip(b) {
			continue
		}
		for _, ins := range b.Instrs {
			t.classify(ins)
		}
	}
	t.planDefers()
	// Pass 2: instructions.
	for i, b := range t.fn.Blocks {
		if skip(b) {
			continue
		}
		if i > 0 {
			t.b.cur = t.blocks[b]
		}
		for _, ins := range b.Instrs {
			if sp := t.span(ins.Pos()); sp.File != "" {
				t.b.lastSpan = sp
			}
			t.instr(ins)
		}
		if t.b.cur.Term == nil && !t.returned(t.b.cur) {
			t.b.cur.Term = ir.Obj{"term": "panic", "message": "potoca: block without terminator", "span": t.b.lastSpan}
		}
	}
	t.checkOrder()
}

// returned reports whether the block ends in a return of an inlined function,
// whose terminator is set when the call is completed.
func (t *fnTranslator) returned(b *ir.Block) bool {
	for _, r := range t.returns {
		if r.block == b {
			return true
		}
	}
	return false
}

// classify records addresses, locals and registers before translation so
// that phi edges may refer to values defined later (loops).
func (t *fnTranslator) classify(ins ssa.Instruction) {
	switch v := ins.(type) {
	case *ssa.FieldAddr:
		if !t.consumed[v] {
			t.addrs[v] = t.fieldAddr(v)
		}
		return
	case *ssa.IndexAddr:
		if !t.consumed[v] {
			t.addrs[v] = t.indexAddr(v)
		}
		return
	case *ssa.Alloc:
		if t.markVarargs(v) {
			return
		}
		if store := pointerCell(v); store != nil {
			// Filled in when the store is classified.
			t.addrs[v] = &address{cell: &address{loose: true, bad: "pointer variable read before it is assigned"}}
			return
		}
		elem := v.Type().(*types.Pointer).Elem()
		ty, reason := t.x.mapType(elem)
		if reason != "" {
			if v.Heap {
				t.unsupported("go.unsupported.alloc", "heap allocation (escaping value) is not supported: "+reason, v.Pos())
			} else {
				t.unsupported("go.unsupported.local", "local variable: "+reason, v.Pos())
			}
			return
		}
		if slicedArray(v) {
			if t.copyable(elem, ty, v.Pos()) {
				id := t.prefix + v.Name()
				t.addRegister(id, ir.SliceType(ty["elem"].(ir.Obj)))
				t.addrs[v] = &address{slice: ir.Reg(id)}
			}
			return
		}
		// A variable whose address escapes in Go's analysis is still local
		// to this call: the only uses of its address that translate are
		// loads, stores and binding it to an inlined call.
		t.addrs[v] = &address{local: t.b.newLocal(v.Comment, ty)}
		return
	case *ssa.Store:
		if a := t.resolve(v.Addr); a != nil && a.cell != nil {
			if to := t.resolve(v.Val); to != nil {
				*a.cell = *to
			} else {
				a.cell.loose = true
				a.cell.bad = fmt.Sprintf("pointer %s of type %s is not modelled", v.Val.Name(), v.Val.Type())
			}
		}
		return
	case *ssa.UnOp:
		if v.Op == token.MUL {
			if a := t.resolve(v.X); a != nil && a.cell != nil {
				t.addrs[v] = a.cell
				return
			}
		}
	case *ssa.Call:
		if isNilCheck(v) {
			t.addrs[v] = t.resolve(v.Call.Args[0])
			return
		}
		if v.Call.Signature().Results().Len() == 0 || len(*v.Referrers()) == 0 {
			return
		}
	case *ssa.MakeInterface:
		if c, ok := v.X.(*ssa.Const); ok && c.Value != nil && c.Value.Kind() == constant.String {
			onlyPanic := true
			for _, r := range *v.Referrers() {
				if _, ok := r.(*ssa.Panic); !ok {
					onlyPanic = false
				}
			}
			if onlyPanic {
				t.panicMsgs[v] = constant.StringVal(c.Value)
				return
			}
		}
	}
	if val, ok := ins.(ssa.Value); ok {
		ty, reason := t.x.mapType(val.Type())
		if t.scalarDuration(val) {
			ty = ir.IntType(64, true, "")
		}
		if reason == "" && !t.consumed[ins] {
			id := t.prefix + val.Name()
			t.regs[val] = id
			t.b.proc.Registers = append(t.b.proc.Registers, ir.Register{ID: id, Ty: ty})
		}
	}
}

func (t *fnTranslator) emit(op string, pos token.Pos, kv ...any) {
	ins := ir.Instr(op, t.spanOf(pos), kv...)
	t.b.cur.Instrs = append(t.b.cur.Instrs, ins)
	if e, ok := effectOf(t.b.proc, ins); ok {
		t.b.effects = append(t.b.effects, e)
	}
}

func (t *fnTranslator) spanOf(pos token.Pos) ir.Span {
	sp := t.span(pos)
	if sp.File == "" {
		return t.b.lastSpan
	}
	return sp
}

// expr converts an operand into an IR expression.
func (t *fnTranslator) expr(v ssa.Value) (ir.Obj, bool) {
	switch v := v.(type) {
	case *ssa.Const:
		return t.constExpr(v)
	case *ssa.Parameter, *ssa.FreeVar:
		e := t.env[v].expr
		return e, e != nil
	}
	if id, ok := t.regs[v]; ok {
		return ir.Reg(id), true
	}
	return nil, false
}

func (t *fnTranslator) constExpr(c *ssa.Const) (ir.Obj, bool) {
	ty, reason := t.x.mapType(c.Type())
	if reason != "" {
		return nil, false
	}
	if c.Value == nil {
		return ir.Const(zeroValue(ty), ty), true
	}
	switch ty["kind"] {
	case "string":
		if c.Value.Kind() == constant.String && utf8.ValidString(constant.StringVal(c.Value)) {
			return ir.Const(ir.StringValue(constant.StringVal(c.Value)), ty), true
		}
	case "duration":
		if c.Value.Kind() == constant.Int {
			return ir.Const(ir.DurationValue(c.Value.ExactString()), ty), true
		}
	case "int":
		if c.Value.Kind() == constant.Int {
			return ir.Const(ir.IntValue(c.Value.ExactString()), ty), true
		}
	case "bool":
		if c.Value.Kind() == constant.Bool {
			return ir.Const(ir.BoolValue(constant.BoolVal(c.Value)), ty), true
		}
	}
	return nil, false
}

func (t *fnTranslator) operand(v ssa.Value, ins ssa.Instruction) (ir.Obj, bool) {
	e, ok := t.expr(v)
	if !ok {
		a := t.resolve(v)
		if a != nil && a.bad != "" {
			t.unsupported("go.unsupported.operand", fmt.Sprintf("%q: %s", ins.String(), a.bad), ins.Pos())
		} else if a != nil && !a.root {
			t.unsupported("go.unsupported.pointer",
				fmt.Sprintf("a pointer is used as a value in %q (aliasing is not supported)", ins.String()), ins.Pos())
		} else if a != nil {
			t.unsupported("go.unsupported.receiver-escape",
				fmt.Sprintf("the receiver is used as a value in %q (aliasing is not supported)", ins.String()), ins.Pos())
		} else {
			t.unsupported("go.unsupported.operand",
				fmt.Sprintf("operand %s of %q has an unsupported type %s", v.Name(), ins.String(), v.Type()), ins.Pos())
		}
	}
	return e, ok
}

var binOps = map[token.Token]string{
	token.ADD: "add", token.SUB: "sub", token.MUL: "mul", token.QUO: "div", token.REM: "rem",
	token.EQL: "eq", token.NEQ: "ne", token.LSS: "lt", token.LEQ: "le", token.GTR: "gt", token.GEQ: "ge",
}

func (t *fnTranslator) instr(ins ssa.Instruction) {
	if t.consumed[ins] {
		return // part of a fmt.Errorf call: see markVarargs
	}
	switch v := ins.(type) {
	case *ssa.DebugRef:
		// Debug-only annotation; carries no semantics.
	case *ssa.FieldAddr:
		// Only an address, reported at its use when it is not supported. But
		// Go panics here if the pointer is nil.
		if a := t.addrs[v]; a.loose {
			t.unsupported("go.unsupported.access", a.bad, v.Pos())
		}
	case *ssa.IndexAddr:
		_, isSlice := v.X.Type().Underlying().(*types.Slice)
		if a := t.addrs[v]; a.loose || (a.bad != "" && isSlice) {
			// Even if nothing uses the address, Go checks the index here.
			t.unsupported("go.unsupported.access", a.bad, v.Pos())
			return
		}
		if isSlice {
			if idx, ok := t.operand(v.Index, ins); ok {
				idxTy, _ := t.x.mapType(v.Index.Type())
				t.checkIndex(idx, lenOf(t.addrs[v].slice), idxTy, "", ins)
			}
			return
		}
		// Go checks array bounds when the address is computed.
		n := v.X.Type().Underlying().(*types.Pointer).Elem().Underlying().(*types.Array).Len()
		t.boundsCheck(v.Index, n, ins)
	case *ssa.Field:
		t.project(v, v.X, func() (ir.Obj, bool) {
			f := v.X.Type().Underlying().(*types.Struct).Field(v.Field)
			if _, reason := t.x.mapField(f); reason != "" {
				t.unsupported("go.unsupported.access", fmt.Sprintf("field %s is not modelled: %s", f.Name(), reason), v.Pos())
				return nil, false
			}
			return ir.FieldStep(f.Name()), true
		})
	case *ssa.Index:
		arr, ok := v.X.Type().Underlying().(*types.Array)
		if !ok {
			t.unsupported("go.unsupported.string", fmt.Sprintf("%q: indexing a string is not supported (strings are opaque)", v.String()), v.Pos())
			return
		}
		t.project(v, v.X, func() (ir.Obj, bool) {
			idx, ok := t.boundsCheck(v.Index, arr.Len(), ins)
			return ir.IndexStep(idx), ok
		})
	case *ssa.MakeSlice:
		t.makeSlice(v)
	case *ssa.MakeMap:
		t.makeMap(v)
	case *ssa.MapUpdate:
		t.mapUpdate(v)
	case *ssa.Lookup:
		t.lookup(v)
	case *ssa.Range:
		t.mapRange(v)
	case *ssa.Next:
		t.mapNext(v)
	case *ssa.Slice:
		t.reslice(v)
	case *ssa.Alloc:
		if a := t.addrs[v]; a != nil && a.slice != nil {
			arr := v.Type().(*types.Pointer).Elem().Underlying().(*types.Array)
			elem, _ := t.x.mapType(arr.Elem())
			n := intConst(arr.Len())
			t.emit("make_slice", v.Pos(), "dst", a.slice["id"], "elem", elem, "len", n, "cap", n)
			return
		}
		// Locals are declared in pass 1. Go zeroes a fresh local.
		if a := t.addrs[v]; a != nil && a.local != "" {
			ty := t.b.proc.Locals[localIndex(a.local)].Ty
			t.emit("store_local", v.Pos(), "local", a.local, "value", ir.Const(zeroValue(ty), ty))
		}
	case *ssa.UnOp:
		t.unop(v)
	case *ssa.BinOp:
		t.binop(v)
	case *ssa.Convert:
		if t.durationConversion(v, v.X) {
			return
		}
		dst, ok := t.regs[v]
		if !ok {
			t.unsupported("go.unsupported.convert", fmt.Sprintf("conversion %q is not supported", v.String()), v.Pos())
			return
		}
		to, _ := t.x.mapType(v.Type())
		from, reason := t.x.mapType(v.X.Type())
		if reason != "" || to["kind"] != "int" || from["kind"] != "int" {
			t.unsupported("go.unsupported.convert", fmt.Sprintf("conversion %q is not supported (integer conversions only)", v.String()), v.Pos())
			return
		}
		x, ok := t.operand(v.X, ins)
		if !ok {
			return
		}
		t.emit("let", v.Pos(), "dst", dst, "value", ir.Convert(to, x))
	case *ssa.ChangeType:
		if t.durationConversion(v, v.X) {
			return
		}
		dst, ok := t.regs[v]
		if !ok {
			t.unsupported("go.unsupported.convert", fmt.Sprintf("conversion %q is not supported", v.String()), v.Pos())
			return
		}
		x, ok := t.operand(v.X, ins)
		if !ok {
			return
		}
		t.emit("let", v.Pos(), "dst", dst, "value", x)
	case *ssa.Store:
		a := t.resolve(v.Addr)
		switch {
		case a != nil && a.cell != nil:
			// A pointer variable: its target was resolved in pass 1 and is
			// reported at use when it is not modelled.
			return
		case a != nil && a.bad != "":
			t.unsupported("go.unsupported.access", a.bad, v.Pos())
			return
		case a == nil || (a.local == "" && a.field == "" && !a.root && a.slice == nil):
			t.unsupported("go.unsupported.store", fmt.Sprintf("store %q to this location is not supported", v.String()), v.Pos())
			return
		}
		t.store(a, v.Val, ins)
	case *ssa.Call:
		t.recordCall(v)
	case *ssa.Extract:
		// The tuple's instruction writes the extracted registers itself.
		switch v.Tuple.(type) {
		case *ssa.Call, *ssa.Lookup, *ssa.Next:
		default:
			t.unsupported("go.unsupported.instruction", fmt.Sprintf("%q is not supported", v.String()), v.Pos())
		}
	case *ssa.MakeClosure:
		if !onlyCalled(v) {
			t.unsupported("go.unsupported.closure", "a closure used as a value is not supported (only calling or deferring it directly)", v.Pos())
		}
	case *ssa.Defer:
		t.deferCall(v)
	case *ssa.RunDefers:
		t.runDefers(v)
	case *ssa.Phi:
		// Resolved as parallel moves on incoming edges (see edgeTarget).
		if _, ok := t.regs[v]; !ok {
			t.unsupported("go.unsupported.phi", fmt.Sprintf("value %s of type %s is not supported", v.Name(), v.Type()), v.Pos())
		}
	case *ssa.MakeInterface:
		if _, ok := t.panicMsgs[v]; !ok {
			t.unsupported("go.unsupported.interface", fmt.Sprintf("%q: interface conversion is not supported", v.String()), v.Pos())
		}
	case *ssa.Jump:
		t.b.cur.Term = ir.Obj{"term": "jump", "target": t.edgeTarget(ins.Block(), 0), "span": t.spanOf(v.Pos())}
	case *ssa.If:
		cond, ok := t.operand(v.Cond, ins)
		if !ok {
			cond = ir.Const(ir.BoolValue(false), ir.BoolType())
		}
		t.b.cur.Term = ir.Obj{
			"term":        "branch",
			"cond":        cond,
			"then_target": t.edgeTarget(ins.Block(), 0),
			"else_target": t.edgeTarget(ins.Block(), 1),
			"span":        t.spanOf(v.Pos()),
		}
	case *ssa.Return:
		if t.callID != 0 {
			t.returns = append(t.returns, returnSite{block: t.b.cur, ins: v})
			return
		}
		vals := []ir.Obj{}
		for _, r := range v.Results {
			e, ok := t.operand(r, ins)
			if !ok {
				e = ir.Const(ir.BoolValue(false), ir.BoolType())
			}
			vals = append(vals, e)
		}
		t.b.cur.Term = ir.Obj{"term": "return", "values": vals, "span": t.spanOf(v.Pos())}
	case *ssa.Panic:
		msg := "panic"
		if m, ok := t.panicMsgs[v.X]; ok {
			msg = m
		} else {
			t.unsupported("go.unsupported.panic-value", "panic with a non-constant value is not supported", v.Pos())
		}
		t.b.cur.Term = ir.Obj{"term": "panic", "message": msg, "span": t.spanOf(v.Pos())}
	default:
		t.unsupported("go.unsupported.instruction", fmt.Sprintf("instruction %q (%T) is not supported", ins.String(), ins), ins.Pos())
	}
}

func localIndex(id string) int {
	n, _ := strconv.Atoi(id[1:])
	return n
}

// project translates reading a field or element of a struct or array value.
func (t *fnTranslator) project(v ssa.Value, x ssa.Value, at func() (ir.Obj, bool)) {
	ins := v.(ssa.Instruction)
	dst, ok := t.regs[v]
	if !ok {
		t.unsupported("go.unsupported.operand", fmt.Sprintf("%q: type %s is not supported", v.String(), v.Type()), v.Pos())
		return
	}
	val, ok := t.operand(x, ins)
	if !ok {
		return
	}
	if s, ok := at(); ok {
		t.emit("let", v.Pos(), "dst", dst, "value", ir.Project(val, []ir.Obj{s}))
	}
}

// isNilCheck recognises the receiver check in the wrapper Go generates for a
// value method called through a pointer. The receiver is never nil here.
func isNilCheck(v *ssa.Call) bool {
	b, ok := v.Call.Value.(*ssa.Builtin)
	return ok && b.Name() == "ssa:wrapnilchk"
}

func (t *fnTranslator) unop(v *ssa.UnOp) {
	dst, hasReg := t.regs[v]
	switch v.Op {
	case token.MUL: // load
		a := t.resolve(v.X)
		if a != nil && a.cell != nil {
			return // a pointer variable: resolved in pass 1, reported at use
		}
		if a != nil && a.bad != "" {
			t.unsupported("go.unsupported.access", a.bad, v.Pos())
			return
		}
		if g, ok := v.X.(*ssa.Global); ok {
			if id, ok := t.x.useSentinel(g); ok && hasReg {
				e := ir.Const(ir.ErrorValue(id), ir.ErrorType())
				t.b.sentinelRegs[dst] = e
				t.emit("let", v.Pos(), "dst", dst, "value", e)
				return
			}
			t.unsupported("go.unsupported.global",
				fmt.Sprintf("read of package variable %s is not supported (only error sentinels initialised once with errors.New)", g.Name()), v.Pos())
			return
		}
		switch {
		case !hasReg:
			t.unsupported("go.unsupported.load", fmt.Sprintf("load %q of type %s is not supported", v.String(), v.Type()), v.Pos())
		case a != nil && (a.local != "" || a.field != "" || a.root || a.slice != nil):
			t.load(dst, a, v.Type(), v)
		default:
			t.unsupported("go.unsupported.load", fmt.Sprintf("load %q is not supported", v.String()), v.Pos())
		}
	case token.SUB, token.NOT:
		if !hasReg {
			t.unsupported("go.unsupported.unop", fmt.Sprintf("%q is not supported", v.String()), v.Pos())
			return
		}
		x, ok := t.operand(v.X, v)
		if !ok {
			return
		}
		op := "neg"
		ty, _ := t.x.mapType(v.Type())
		if v.Op == token.NOT {
			op = "not"
		} else if ty["kind"] != "int" && ty["kind"] != "duration" {
			t.unsupported("go.unsupported.unop", fmt.Sprintf("%q: negation of non-integers is not supported", v.String()), v.Pos())
			return
		}
		t.emit("let", v.Pos(), "dst", dst, "value", ir.Unary(op, ty, x))
	case token.XOR:
		t.unsupported("go.unsupported.bitwise", fmt.Sprintf("%q: bitwise operators are not supported yet", v.String()), v.Pos())
	case token.ARROW:
		t.unsupported("go.unsupported.channel", fmt.Sprintf("%q: channel operations are not supported yet", v.String()), v.Pos())
	default:
		t.unsupported("go.unsupported.unop", fmt.Sprintf("%q is not supported", v.String()), v.Pos())
	}
}

func (t *fnTranslator) binop(v *ssa.BinOp) {
	op, ok := binOps[v.Op]
	if !ok {
		t.unsupported("go.unsupported.bitwise", fmt.Sprintf("%q: operator %s is not supported yet", v.String(), v.Op), v.Pos())
		return
	}
	dst, hasReg := t.regs[v]
	operandTy, reason := t.x.mapType(v.X.Type())
	if operandTy["kind"] == "string" && op != "eq" && op != "ne" {
		t.unsupported("go.unsupported.string", fmt.Sprintf("%q: only == and != are supported on strings (they are opaque)", v.String()), v.Pos())
		return
	}
	if !hasReg || reason != "" {
		t.unsupported("go.unsupported.binop", fmt.Sprintf("%q on type %s is not supported", v.String(), v.X.Type()), v.Pos())
		return
	}
	if operandTy["kind"] == "duration" && (op == "mul" || op == "div" || op == "rem") {
		t.durationOp(op, v)
		return
	}
	if holdsTime(operandTy) {
		t.unsupported("go.unsupported.time", fmt.Sprintf("%q: == on time.Time also compares the time zone and the monotonic clock, which are not modelled; use Equal", v.String()), v.Pos())
		return
	}
	if operandTy["kind"] != "int" && operandTy["kind"] != "duration" && op != "eq" && op != "ne" {
		t.unsupported("go.unsupported.binop", fmt.Sprintf("%q on type %s is not supported", v.String(), v.X.Type()), v.Pos())
		return
	}
	if operandTy["kind"] == "slice" || operandTy["kind"] == "map" {
		s := v.X
		if c, ok := s.(*ssa.Const); ok && c.Value == nil {
			s = v.Y // Go allows comparing slices and maps with nil only
		}
		if e, ok := t.operand(s, v); ok {
			e = ir.Unary("is_nil", ir.BoolType(), e)
			if op == "ne" {
				e = ir.Unary("not", ir.BoolType(), e)
			}
			t.emit("let", v.Pos(), "dst", dst, "value", e)
		}
		return
	}
	if isAggregate(operandTy) {
		if why := t.x.incomplete(v.X.Type()); why != "" {
			t.unsupported("go.unsupported.binop", fmt.Sprintf("%q: comparing a whole %s is not supported: %s", v.String(), v.X.Type(), why), v.Pos())
			return
		}
	}
	if operandTy["kind"] == "error" {
		_, okX := t.knownError(v.X)
		_, okY := t.knownError(v.Y)
		if !okX && !okY {
			t.unsupported("go.unsupported.error-compare",
				fmt.Sprintf("%q: errors can only be compared with nil or an error sentinel", v.String()), v.Pos())
			return
		}
	}
	l, ok1 := t.operand(v.X, v)
	r, ok2 := t.operand(v.Y, v)
	if !ok1 || !ok2 {
		return
	}
	if op == "div" || op == "rem" {
		zero := ir.Const(ir.IntValue("0"), operandTy)
		t.emit("panic_if", v.Pos(), "cond", ir.Binary("eq", operandTy, r, zero),
			"message", "runtime error: integer divide by zero")
	}
	t.emit("let", v.Pos(), "dst", dst, "value", ir.Binary(op, operandTy, l, r))
}

// edgeTarget builds the IR target for successor j of block b, including the
// parallel moves that resolve phi nodes of the successor.
func (t *fnTranslator) edgeTarget(b *ssa.BasicBlock, j int) ir.Target {
	succ := b.Succs[j]
	// Which occurrence of b among succ.Preds corresponds to edge j?
	occurrence := 0
	for k := 0; k < j; k++ {
		if b.Succs[k] == succ {
			occurrence++
		}
	}
	edge := -1
	for k, p := range succ.Preds {
		if p == b {
			if occurrence == 0 {
				edge = k
				break
			}
			occurrence--
		}
	}
	target := ir.Target{Block: t.blocks[succ].ID, Moves: []ir.Move{}}
	for _, ins := range succ.Instrs {
		phi, ok := ins.(*ssa.Phi)
		if !ok {
			break
		}
		dst, ok := t.regs[phi]
		if !ok || edge < 0 {
			continue
		}
		val, ok := t.operand(phi.Edges[edge], phi)
		if !ok {
			continue
		}
		target.Moves = append(target.Moves, ir.Move{Dst: dst, Value: val})
	}
	return target
}
