package extract

import (
	"fmt"
	"go/token"
	"go/types"
	"slices"
	"strconv"
	"strings"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// maxInlinedCalls bounds the size of one action's model (ADR 0011).
const maxInlinedCalls = 1000

// procBuilder is the IR procedure under construction. It is shared by the
// translators of the action and of every function inlined into it.
type procBuilder struct {
	proc     *ir.Procedure
	cur      *ir.Block
	lastSpan ir.Span
	// reported avoids repeating a diagnostic for each inlined copy.
	reported map[string]bool
	limitHit bool
	temps    int
	// iterations over maps, checked once all blocks are known.
	iterations []iterNext
	// sentinelRegs are the registers that always hold one sentinel.
	sentinelRegs map[string]ir.Obj
	// effects lists what the emitted instructions do, in emission order.
	effects []effect
}

func (p *procBuilder) newBlock() *ir.Block {
	b := &ir.Block{ID: len(p.proc.Blocks), Instrs: []ir.Obj{}}
	p.proc.Blocks = append(p.proc.Blocks, b)
	return b
}

func (p *procBuilder) newLocal(name string, ty ir.Obj) string {
	id := "l" + strconv.Itoa(len(p.proc.Locals))
	p.proc.Locals = append(p.proc.Locals, ir.Local{ID: id, Name: name, Ty: ty})
	return id
}

// address is what a pointer value denotes. Pointers have no IR value: they
// are resolved to the place they point at, or reported.
type address struct {
	root  bool   // the receiver itself
	field string // a data field of the receiver
	path  []step // projections inside field, local or element
	// slice is set for heap arrays: the array itself when index is nil, or
	// slice[index], evaluated by owner.
	slice ir.Obj
	index ssa.Value
	owner *fnTranslator
	mutex string   // a mutex field of the receiver
	rw    bool     // the mutex is a sync.RWMutex
	group string   // a sync.WaitGroup field of the receiver
	local string   // a local variable
	cell  *address // a variable that holds a pointer and is assigned once
	bad   string   // why the address is not modelled
	loose bool     // bad, and what the address is based on may be nil
}

// binding is what a parameter or captured variable stands for in an inlined
// body: a value of the caller, or an address.
type binding struct {
	expr ir.Obj
	addr *address
}

// resolve returns the address v denotes, or nil when v is not an address the
// translator knows.
func (t *fnTranslator) resolve(v ssa.Value) *address {
	switch v.(type) {
	case *ssa.Parameter, *ssa.FreeVar:
		return t.env[v].addr
	}
	return t.addrs[v]
}

func (t *fnTranslator) bind(v ssa.Value) binding {
	if a := t.resolve(v); a != nil {
		return binding{addr: a}
	}
	if e, ok := t.expr(v); ok {
		return binding{expr: e}
	}
	// Reported only if the callee uses it.
	return binding{addr: &address{loose: true, bad: fmt.Sprintf("argument %s has type %s, which is not modelled", v.Name(), v.Type())}}
}

// funcName names a function the way Go prints it, relative to the target.
func (t *fnTranslator) funcName(fn *ssa.Function) string {
	return fn.RelString(t.x.pkg.Types)
}

// callContext describes how the current function was reached.
func (t *fnTranslator) callContext() string {
	if t.callID == 0 {
		return ""
	}
	var parts []string
	for id := t.callID; id != 0; {
		c := t.b.proc.Calls[id-1]
		parts = append(parts, fmt.Sprintf("%s, called at %s:%d", c.Function, c.Site.File, c.Site.Line))
		id = c.Site.Call
	}
	return " (in " + strings.Join(parts, "; in ") + ")"
}

// resultRegs returns, per result of the call, the registers that receive it.
func (t *fnTranslator) resultRegs(v *ssa.Call) [][]string {
	n := v.Call.Signature().Results().Len()
	out := make([][]string, n)
	if n == 1 {
		if r, ok := t.regs[v]; ok {
			out[0] = []string{r}
		}
		return out
	}
	return t.tupleRegs(v, n)
}

// call translates a call or a deferred call. dsts receives the results.
func (t *fnTranslator) call(cc *ssa.CallCommon, pos token.Pos, dsts [][]string, deferred bool) {
	if b, ok := cc.Value.(*ssa.Builtin); ok {
		if b.Name() == "ssa:wrapnilchk" {
			return // the receiver of an action is never nil: see isNilCheck
		}
		if b.Name() == "recover" {
			t.unsupported("go.unsupported.recover", "recover is not supported: the model stops at the first panic", pos)
			return
		}
		t.builtin(b.Name(), cc, pos, dsts)
		return
	}
	if cc.IsInvoke() {
		t.unsupported("go.unsupported.call",
			fmt.Sprintf("call to %s goes through an interface, so the callee is not known statically", cc.Method.FullName()), pos)
		return
	}
	callee := cc.StaticCallee()
	if callee == nil {
		t.unsupported("go.unsupported.call",
			fmt.Sprintf("call through the function value %s: the callee is not known statically", cc.Value.Name()), pos)
		return
	}
	if t.intrinsic(callee, cc, pos, dsts) {
		return
	}
	name := callee.String()
	if len(callee.Blocks) == 0 {
		t.unsupported("go.unsupported.call",
			fmt.Sprintf("call to %s is not supported: only functions of the main module are inlined (besides locking and unlocking sync.Mutex and sync.RWMutex, sync.WaitGroup, sync/atomic, errors.New, errors.Is, fmt.Errorf and part of time)", name), pos)
		return
	}
	if callee.Synthetic != "" && callee.Origin() == nil {
		t.unsupported("go.unsupported.call",
			fmt.Sprintf("call to %s goes through a compiler-generated wrapper (%s), which is not supported", name, callee.Synthetic), pos)
		return
	}
	for f := t; f != nil; f = f.caller {
		if f.fn == callee {
			cycle := []string{t.funcName(callee)}
			for g := t; g != f; g = g.caller {
				cycle = append(cycle, t.funcName(g.fn))
			}
			cycle = append(cycle, t.funcName(callee))
			slices.Reverse(cycle)
			t.unsupported("go.unsupported.recursion",
				fmt.Sprintf("recursive call: %s. Recursion is not supported; no depth is explored", strings.Join(cycle, " → ")), pos)
			return
		}
	}
	if len(t.b.proc.Calls) >= maxInlinedCalls {
		if !t.b.limitHit {
			t.b.limitHit = true
			t.unsupported("go.unsupported.call-limit",
				fmt.Sprintf("the action expands to more than %d inlined calls", maxInlinedCalls), pos)
		}
		return
	}
	t.inline(callee, cc, pos, dsts, deferred)
}

// intrinsic translates the few library functions the IR has operations for.
func (t *fnTranslator) intrinsic(callee *ssa.Function, cc *ssa.CallCommon, pos token.Pos, dsts [][]string) bool {
	switch callee.String() {
	case "(*sync.Mutex).Lock", "(*sync.Mutex).Unlock",
		"(*sync.RWMutex).Lock", "(*sync.RWMutex).Unlock", "(*sync.RWMutex).RLock", "(*sync.RWMutex).RUnlock":
		a := t.resolve(cc.Args[0])
		if a == nil || a.mutex == "" {
			t.unsupported("go.unsupported.mutex", fmt.Sprintf("%s on a mutex that is not a field of the receiver is not supported", callee), pos)
			return true
		}
		if a.rw && callee.Name() == "Lock" {
			// A waiting writer keeps new readers out.
			t.emit("announce_lock", pos, "mutex", a.mutex)
		}
		ops := map[string]string{"Lock": "lock", "Unlock": "unlock", "RLock": "lock_shared", "RUnlock": "unlock_shared"}
		t.emit(ops[callee.Name()], pos, "mutex", a.mutex)
		return true
	case "(*sync.WaitGroup).Add", "(*sync.WaitGroup).Done", "(*sync.WaitGroup).Wait":
		a := t.resolve(cc.Args[0])
		if a == nil || a.group == "" {
			t.unsupported("go.unsupported.waitgroup", fmt.Sprintf("%s on a WaitGroup that is not a field of the receiver is not supported", callee), pos)
			return true
		}
		if callee.Name() == "Wait" {
			t.emit("group_wait", pos, "group", a.group)
			return true
		}
		delta := ir.Const(ir.IntValue("-1"), ir.IntType(64, true, ""))
		if callee.Name() == "Add" {
			var ok bool
			if delta, ok = t.expr(cc.Args[1]); !ok {
				t.unsupported("go.unsupported.waitgroup", "the argument of Add is not modelled", pos)
				return true
			}
		}
		t.emit("group_add", pos, "group", a.group, "delta", delta)
		return true
	case "errors.New":
		msg, ok := errorsNewMessage(cc)
		if !ok {
			return false
		}
		if len(dsts) == 0 {
			return true
		}
		id := t.newError("errors.New", &msg, pos)
		for _, dst := range dsts[0] {
			t.emit("let", pos, "dst", dst, "value", ir.Const(ir.ErrorValue(id), ir.ErrorType()))
		}
		return true
	case "errors.Is":
		t.errorsIs(cc, pos, dsts)
		return true
	case "fmt.Errorf":
		t.errorf(cc, pos, dsts)
		return true
	}
	if t.timeCall(callee, cc, pos, dsts) {
		return true
	}
	return t.atomicCall(callee, cc, pos, dsts)
}

// inline copies the callee's body at the current point.
func (t *fnTranslator) inline(callee *ssa.Function, cc *ssa.CallCommon, pos token.Pos, dsts [][]string, deferred bool) {
	id := len(t.b.proc.Calls) + 1
	t.b.proc.Calls = append(t.b.proc.Calls, ir.CallSite{
		ID: id, Function: t.funcName(callee), Site: t.spanOf(pos), Deferred: deferred,
	})
	c := newTranslator(t.x, callee, t.b)
	c.caller = t
	c.callID = id
	c.prefix = "c" + strconv.Itoa(id) + "_"
	for i, p := range callee.Params {
		c.env[p] = t.bind(cc.Args[i])
	}
	if mc, ok := cc.Value.(*ssa.MakeClosure); ok {
		for i, fv := range callee.FreeVars {
			c.env[fv] = t.bind(mc.Bindings[i])
		}
	}
	t.x.inlined[callee] = true
	saved := t.b.lastSpan
	if sp := c.span(callee.Pos()); sp.File != "" {
		t.b.lastSpan = sp
	}
	c.body()
	t.b.lastSpan = saved

	// Leave the callee: assign the results and continue in the caller.
	type out struct {
		dst string
		val ir.Obj
	}
	results := func(r returnSite) []out {
		var outs []out
		for i, v := range r.ins.Results {
			if i >= len(dsts) || len(dsts[i]) == 0 {
				continue
			}
			e, ok := c.operand(v, r.ins)
			if !ok {
				continue
			}
			for _, d := range dsts[i] {
				outs = append(outs, out{d, e})
			}
		}
		return outs
	}
	switch len(c.returns) {
	case 0:
		// The callee never returns; what follows is unreachable.
		t.b.cur = t.b.newBlock()
	case 1:
		r := c.returns[0]
		t.b.cur = r.block
		for _, o := range results(r) {
			t.b.cur.Instrs = append(t.b.cur.Instrs, ir.Instr("let", c.spanOf(r.ins.Pos()), "dst", o.dst, "value", o.val))
		}
	default:
		cont := t.b.newBlock()
		for _, r := range c.returns {
			target := ir.Target{Block: cont.ID, Moves: []ir.Move{}}
			for _, o := range results(r) {
				target.Moves = append(target.Moves, ir.Move{Dst: o.dst, Value: o.val})
			}
			r.block.Term = ir.Obj{"term": "jump", "target": target, "span": c.spanOf(r.ins.Pos())}
		}
		t.b.cur = cont
	}
}

type returnSite struct {
	block *ir.Block
	ins   *ssa.Return
}

// deferSite is one defer statement lowered to explicit operations.
type deferSite struct {
	ins *ssa.Defer
	// flag is the local that records whether the defer was registered; empty
	// when every return after it is dominated by it.
	flag string
}

// planDefers decides how this function's defers are translated. Methods under
// contract that only defer unlocks keep the dynamic stack of V0.1, which also
// covers loops; everything else is lowered (ADR 0011).
func (t *fnTranslator) planDefers() {
	var sites []*ssa.Defer
	var runs []*ssa.BasicBlock
	onlyUnlocks := true
	for _, b := range topological(t.fn) {
		for _, ins := range b.Instrs {
			switch v := ins.(type) {
			case *ssa.Defer:
				sites = append(sites, v)
				if !t.isUnlock(&v.Call) {
					onlyUnlocks = false
				}
			case *ssa.RunDefers:
				runs = append(runs, b)
			}
		}
	}
	if len(sites) == 0 || (t.callID == 0 && onlyUnlocks) {
		return
	}
	t.lowered = map[*ssa.Defer]*deferSite{}
	for _, d := range sites {
		if inCycle(d.Block()) {
			t.unsupported("go.unsupported.defer",
				fmt.Sprintf("%q: a defer inside a loop can be registered any number of times, which is not supported here", d.String()), d.Pos())
			continue
		}
		if !t.isUnlock(&d.Call) && !t.isRWUnlock(&d.Call) {
			t.b.proc.DefersEffects = true
		}
		s := &deferSite{ins: d}
		for _, r := range runs {
			if reaches(d.Block(), r) && !d.Block().Dominates(r) {
				s.flag = t.b.newLocal("defer registered", ir.BoolType())
				t.emit("store_local", d.Pos(), "local", s.flag, "value", ir.Const(ir.BoolValue(false), ir.BoolType()))
				break
			}
		}
		t.lowered[d] = s
		t.deferOrder = append(t.deferOrder, s)
	}
}

func (t *fnTranslator) isUnlock(cc *ssa.CallCommon) bool {
	callee := cc.StaticCallee()
	if callee == nil || callee.String() != "(*sync.Mutex).Unlock" || len(cc.Args) != 1 {
		return false
	}
	a := t.resolve(cc.Args[0])
	return a != nil && a.mutex != ""
}

func (t *fnTranslator) isRWUnlock(cc *ssa.CallCommon) bool {
	callee := cc.StaticCallee()
	if callee == nil {
		return false
	}
	switch callee.String() {
	case "(*sync.RWMutex).Unlock", "(*sync.RWMutex).RUnlock":
		a := t.resolve(cc.Args[0])
		return a != nil && a.mutex != ""
	}
	return false
}

func (t *fnTranslator) deferCall(v *ssa.Defer) {
	if t.lowered == nil {
		t.emit("defer_unlock", v.Pos(), "mutex", t.resolve(v.Call.Args[0]).mutex)
		return
	}
	s, ok := t.lowered[v]
	if !ok {
		return // reported by planDefers
	}
	if s.flag != "" {
		t.emit("store_local", v.Pos(), "local", s.flag, "value", ir.Const(ir.BoolValue(true), ir.BoolType()))
	}
}

func (t *fnTranslator) runDefers(v *ssa.RunDefers) {
	if t.lowered == nil {
		if t.callID == 0 {
			t.emit("run_defers", v.Pos())
		}
		return // an inlined function without defers
	}
	for i := len(t.deferOrder) - 1; i >= 0; i-- {
		s := t.deferOrder[i]
		from := s.ins.Block()
		if from != v.Block() && !reaches(from, v.Block()) {
			continue
		}
		if s.flag == "" {
			t.call(&s.ins.Call, s.ins.Pos(), nil, true)
			continue
		}
		reg := t.prefix + "d" + s.flag
		t.addRegister(reg, ir.BoolType())
		t.emit("load_local", s.ins.Pos(), "dst", reg, "local", s.flag)
		head, body, next := t.b.cur, t.b.newBlock(), t.b.newBlock()
		sp := t.spanOf(s.ins.Pos())
		head.Term = ir.Obj{
			"term": "branch", "cond": ir.Reg(reg),
			"then_target": ir.Target{Block: body.ID, Moves: []ir.Move{}},
			"else_target": ir.Target{Block: next.ID, Moves: []ir.Move{}},
			"span":        sp,
		}
		t.b.cur = body
		t.call(&s.ins.Call, s.ins.Pos(), nil, true)
		t.b.cur.Term = ir.Obj{"term": "jump", "target": ir.Target{Block: next.ID, Moves: []ir.Move{}}, "span": sp}
		t.b.cur = next
	}
}

func (t *fnTranslator) addRegister(id string, ty ir.Obj) {
	for _, r := range t.b.proc.Registers {
		if r.ID == id {
			return
		}
	}
	t.b.proc.Registers = append(t.b.proc.Registers, ir.Register{ID: id, Ty: ty})
}

// topological lists the blocks in reverse postorder. For two blocks outside
// any cycle it agrees with the order in which they can execute.
func topological(fn *ssa.Function) []*ssa.BasicBlock {
	var post []*ssa.BasicBlock
	seen := map[*ssa.BasicBlock]bool{}
	var visit func(b *ssa.BasicBlock)
	visit = func(b *ssa.BasicBlock) {
		seen[b] = true
		for _, s := range b.Succs {
			if !seen[s] {
				visit(s)
			}
		}
		post = append(post, b)
	}
	visit(fn.Blocks[0])
	slices.Reverse(post)
	return post
}

// reaches reports whether a path of at least one edge leads from a to b.
func reaches(a, b *ssa.BasicBlock) bool {
	seen := map[*ssa.BasicBlock]bool{}
	work := append([]*ssa.BasicBlock(nil), a.Succs...)
	for len(work) > 0 {
		x := work[len(work)-1]
		work = work[:len(work)-1]
		if x == b {
			return true
		}
		if !seen[x] {
			seen[x] = true
			work = append(work, x.Succs...)
		}
	}
	return false
}

func inCycle(b *ssa.BasicBlock) bool { return reaches(b, b) }

// pointerCell recognises a variable that holds a pointer, is assigned exactly
// once before anything else can read it, and is otherwise only read. Go
// introduces one when a closure captures the receiver or a pointer parameter.
func pointerCell(v *ssa.Alloc) *ssa.Store {
	if _, ok := v.Type().(*types.Pointer).Elem().Underlying().(*types.Pointer); !ok {
		return nil
	}
	var store *ssa.Store
	var others []ssa.Instruction
	for _, ref := range *v.Referrers() {
		switch r := ref.(type) {
		case *ssa.Store:
			if r.Addr != v || store != nil {
				return nil
			}
			store = r
		case *ssa.UnOp:
			others = append(others, r)
		case *ssa.MakeClosure:
			if !onlyReads(r, v) {
				return nil
			}
			others = append(others, r)
		case *ssa.DebugRef:
		default:
			return nil
		}
	}
	if store == nil || inCycle(v.Block()) || inCycle(store.Block()) {
		return nil
	}
	for _, o := range others {
		if o.Block() == store.Block() {
			if instrIndex(o) < instrIndex(store) {
				return nil
			}
		} else if !store.Block().Dominates(o.Block()) {
			return nil
		}
	}
	return store
}

// onlyReads reports whether the closure only loads the captured variable.
func onlyReads(mc *ssa.MakeClosure, v ssa.Value) bool {
	fn := mc.Fn.(*ssa.Function)
	for i, b := range mc.Bindings {
		if b != v {
			continue
		}
		for _, ref := range *fn.FreeVars[i].Referrers() {
			switch r := ref.(type) {
			case *ssa.UnOp, *ssa.DebugRef:
			case *ssa.MakeClosure:
				if !onlyReads(r, fn.FreeVars[i]) {
					return false
				}
			default:
				return false
			}
		}
	}
	return true
}

func instrIndex(ins ssa.Instruction) int {
	for i, x := range ins.Block().Instrs {
		if x == ins {
			return i
		}
	}
	return -1
}

// onlyCalled reports whether a closure value is used only as the callee of
// calls and defers, so that every use of it is translated there.
func onlyCalled(v *ssa.MakeClosure) bool {
	for _, ref := range *v.Referrers() {
		switch r := ref.(type) {
		case *ssa.Call:
			if r.Call.Value != v || usedAsArg(&r.Call, v) {
				return false
			}
		case *ssa.Defer:
			if r.Call.Value != v || usedAsArg(&r.Call, v) {
				return false
			}
		case *ssa.DebugRef:
		default:
			return false
		}
	}
	return true
}

func usedAsArg(cc *ssa.CallCommon, v ssa.Value) bool {
	return slices.Contains(cc.Args, v)
}
