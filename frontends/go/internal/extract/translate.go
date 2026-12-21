package extract

import (
	"fmt"
	"go/constant"
	"go/token"
	"go/types"
	"strconv"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// fnTranslator translates one SSA function into an IR procedure.
type fnTranslator struct {
	x      *extractor
	fn     *ssa.Function
	proc   *ir.Procedure
	recv   *ssa.Parameter
	params map[*ssa.Parameter]string
	// places maps FieldAddr/IndexAddr values on the receiver to IR places.
	places map[ssa.Value]ir.Obj
	// badAddrs maps addresses that cannot be modelled to the reason.
	badAddrs map[ssa.Value]string
	mutexes  map[ssa.Value]string
	locals   map[*ssa.Alloc]string
	regs     map[ssa.Value]string
	// panicMsgs maps MakeInterface values used only by panic to their message.
	panicMsgs map[ssa.Value]string
	cur       *ir.Block
	lastSpan  ir.Span
}

func (x *extractor) translate(name string, obj *types.Func, fn *ssa.Function) *ir.Procedure {
	t := &fnTranslator{
		x:         x,
		fn:        fn,
		params:    map[*ssa.Parameter]string{},
		places:    map[ssa.Value]ir.Obj{},
		badAddrs:  map[ssa.Value]string{},
		mutexes:   map[ssa.Value]string{},
		locals:    map[*ssa.Alloc]string{},
		regs:      map[ssa.Value]string{},
		panicMsgs: map[ssa.Value]string{},
	}
	t.proc = &ir.Procedure{
		Name:      name,
		Params:    []ir.Param{},
		Results:   []ir.Obj{},
		Locals:    []ir.Local{},
		Registers: []ir.Register{},
		Blocks:    []*ir.Block{},
		Span:      x.span(obj.Pos()),
		Supported: true,
	}
	t.lastSpan = t.proc.Span
	t.run()
	return t.proc
}

func (t *fnTranslator) unsupported(code, msg string, pos token.Pos) {
	sp := t.x.span(pos)
	if sp.File == "" {
		sp = t.lastSpan
	}
	t.proc.Supported = false
	t.x.diag(code, "error", msg, sp, t.proc.Name)
}

func (t *fnTranslator) run() {
	sig := t.fn.Signature
	if sig.Recv() == nil {
		t.unsupported("go.unsupported.receiver", "not a method", t.fn.Pos())
		return
	}
	if _, ok := sig.Recv().Type().(*types.Pointer); !ok {
		t.unsupported("go.unsupported.receiver",
			fmt.Sprintf("method %s has a value receiver; only pointer-receiver methods can change state", t.proc.Name), t.fn.Pos())
		return
	}
	if t.fn.Synthetic != "" {
		// The pointer method set wraps value-receiver methods; say so
		// rather than calling them promoted.
		if obj, ok := t.fn.Object().(*types.Func); ok {
			if r := obj.Signature().Recv(); r != nil {
				if _, ptr := r.Type().(*types.Pointer); !ptr && t.x.isTarget(r.Type()) {
					t.unsupported("go.unsupported.receiver",
						fmt.Sprintf("method %s has a value receiver; only pointer-receiver methods can change state", t.proc.Name), obj.Pos())
					return
				}
			}
		}
		t.unsupported("go.unsupported.promoted",
			fmt.Sprintf("method %s is synthetic (%s); promoted methods are not supported", t.proc.Name, t.fn.Synthetic), t.fn.Pos())
		return
	}
	if len(t.fn.Blocks) == 0 {
		t.unsupported("go.unsupported.body", fmt.Sprintf("method %s has no Go body", t.proc.Name), t.fn.Pos())
		return
	}
	if len(t.fn.FreeVars) > 0 || len(t.fn.AnonFuncs) > 0 {
		t.unsupported("go.unsupported.closure", "closures are not supported", t.fn.Pos())
	}
	t.recv = t.fn.Params[0]
	for i, p := range t.fn.Params[1:] {
		name := p.Name()
		if name == "" || name == "_" {
			name = "p" + strconv.Itoa(i)
		}
		ty, reason := t.x.mapType(p.Type())
		if reason != "" {
			t.unsupported("go.unsupported.param", fmt.Sprintf("parameter %s: %s", name, reason), p.Pos())
			ty = ir.BoolType()
		} else if ty["kind"] == "array" {
			t.unsupported("go.unsupported.param", fmt.Sprintf("parameter %s: array parameters are not supported", name), p.Pos())
		}
		t.params[p] = name
		t.proc.Params = append(t.proc.Params, ir.Param{Name: name, Ty: ty})
	}
	res := sig.Results()
	for i := 0; i < res.Len(); i++ {
		ty, reason := t.x.mapType(res.At(i).Type())
		if reason != "" {
			t.unsupported("go.unsupported.result", "result: "+reason, t.fn.Pos())
			ty = ir.BoolType()
		}
		t.proc.Results = append(t.proc.Results, ty)
	}

	// Pass 1: addresses, locals and registers, in dominator order so that
	// every address is classified before its uses.
	for _, b := range t.fn.DomPreorder() {
		for _, ins := range b.Instrs {
			t.classify(ins)
		}
	}
	// Pass 2: instructions.
	for _, b := range t.fn.Blocks {
		t.cur = &ir.Block{ID: b.Index, Instrs: []ir.Obj{}}
		t.proc.Blocks = append(t.proc.Blocks, t.cur)
		for _, ins := range b.Instrs {
			if sp := t.x.span(ins.Pos()); sp.File != "" {
				t.lastSpan = sp
			}
			t.instr(ins)
		}
		if t.cur.Term == nil {
			t.cur.Term = ir.Obj{"term": "panic", "message": "potoca: block without terminator", "span": t.lastSpan}
		}
	}
}

// classify records addresses, locals and registers before translation so
// that phi edges may refer to values defined later (loops).
func (t *fnTranslator) classify(ins ssa.Instruction) {
	switch v := ins.(type) {
	case *ssa.FieldAddr:
		if v.X != t.recv {
			t.badAddrs[v] = "access to a field of something other than the receiver is not supported"
			return
		}
		f := t.x.structT.Field(v.Field)
		info := t.x.fields[f.Name()]
		switch {
		case info.mutex:
			t.mutexes[v] = f.Name()
		case info.reason != "":
			t.badAddrs[v] = fmt.Sprintf("field %s is not modelled: %s", f.Name(), info.reason)
		default:
			t.places[v] = ir.FieldPlace(f.Name())
		}
		return
	case *ssa.IndexAddr:
		base, ok := t.places[v.X]
		if !ok || base["place"] != "field" {
			t.badAddrs[v] = "indexing is only supported on array fields of the receiver"
			return
		}
		field := base["field"].(string)
		if t.x.fields[field].ty["kind"] != "array" {
			t.badAddrs[v] = "indexing is only supported on array fields"
			return
		}
		// The index expression is resolved in pass 2 (it may be a register).
		t.places[v] = ir.IndexPlace(field, nil)
		return
	case *ssa.Alloc:
		if v.Heap {
			t.unsupported("go.unsupported.alloc", "heap allocation (escaping value) is not supported", v.Pos())
			return
		}
		elem := v.Type().(*types.Pointer).Elem()
		ty, reason := t.x.mapType(elem)
		if reason != "" || ty["kind"] == "array" {
			if reason == "" {
				reason = "local arrays are not supported"
			}
			t.unsupported("go.unsupported.local", "local variable: "+reason, v.Pos())
			return
		}
		id := "l" + strconv.Itoa(len(t.proc.Locals))
		t.locals[v] = id
		t.proc.Locals = append(t.proc.Locals, ir.Local{ID: id, Name: v.Comment, Ty: ty})
		return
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
		if _, isCall := ins.(*ssa.Call); isCall && val.Type() == types.NewTuple() {
			return
		}
		ty, reason := t.x.mapType(val.Type())
		if reason == "" && ty["kind"] != "array" {
			id := val.Name()
			t.regs[val] = id
			t.proc.Registers = append(t.proc.Registers, ir.Register{ID: id, Ty: ty})
		}
	}
}

func (t *fnTranslator) emit(op string, pos token.Pos, kv ...any) {
	sp := t.x.span(pos)
	if sp.File == "" {
		sp = t.lastSpan
	}
	t.cur.Instrs = append(t.cur.Instrs, ir.Instr(op, sp, kv...))
}

func (t *fnTranslator) spanOf(pos token.Pos) ir.Span {
	sp := t.x.span(pos)
	if sp.File == "" {
		return t.lastSpan
	}
	return sp
}

// expr converts an operand into an IR expression.
func (t *fnTranslator) expr(v ssa.Value) (ir.Obj, bool) {
	switch v := v.(type) {
	case *ssa.Const:
		return t.constExpr(v)
	case *ssa.Parameter:
		if v == t.recv {
			return nil, false
		}
		return ir.ParamRef(t.params[v]), true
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
	switch ty["kind"] {
	case "error":
		if c.Value == nil {
			return ir.Const(ir.NilError(), ty), true
		}
	case "int":
		if c.Value == nil {
			return ir.Const(ir.IntValue("0"), ty), true
		}
		if c.Value.Kind() == constant.Int {
			return ir.Const(ir.IntValue(c.Value.ExactString()), ty), true
		}
	case "bool":
		if c.Value == nil {
			return ir.Const(ir.BoolValue(false), ty), true
		}
		if c.Value.Kind() == constant.Bool {
			return ir.Const(ir.BoolValue(constant.BoolVal(c.Value)), ty), true
		}
	}
	return nil, false
}

func (t *fnTranslator) operand(v ssa.Value, ins ssa.Instruction) (ir.Obj, bool) {
	e, ok := t.expr(v)
	if !ok {
		if v == t.recv {
			t.unsupported("go.unsupported.receiver-escape",
				fmt.Sprintf("the receiver is used as a value in %q (aliasing is not supported)", ins.String()), ins.Pos())
		} else {
			t.unsupported("go.unsupported.operand",
				fmt.Sprintf("operand %s of %q has an unsupported type %s", v.Name(), ins.String(), v.Type()), ins.Pos())
		}
	}
	return e, ok
}

// place resolves an address operand used by a load or store.
func (t *fnTranslator) place(addr ssa.Value, ins ssa.Instruction) (ir.Obj, bool) {
	if reason, bad := t.badAddrs[addr]; bad {
		t.unsupported("go.unsupported.access", reason, ins.Pos())
		return nil, false
	}
	p, ok := t.places[addr]
	if !ok {
		return nil, false
	}
	if p["place"] == "index" {
		ia := addr.(*ssa.IndexAddr)
		idx, ok := t.operand(ia.Index, ins)
		if !ok {
			return nil, false
		}
		return ir.IndexPlace(p["field"].(string), idx), true
	}
	return p, true
}

var binOps = map[token.Token]string{
	token.ADD: "add", token.SUB: "sub", token.MUL: "mul", token.QUO: "div", token.REM: "rem",
	token.EQL: "eq", token.NEQ: "ne", token.LSS: "lt", token.LEQ: "le", token.GTR: "gt", token.GEQ: "ge",
}

func (t *fnTranslator) instr(ins ssa.Instruction) {
	switch v := ins.(type) {
	case *ssa.DebugRef:
		// Debug-only annotation; carries no semantics.
	case *ssa.FieldAddr:
		// Address computation only. Unsupported addresses are reported at use.
	case *ssa.IndexAddr:
		if _, ok := t.places[v]; !ok {
			return
		}
		// Go checks array bounds when the address is computed.
		idx, ok := t.operand(v.Index, ins)
		if !ok {
			return
		}
		field := t.places[v]["field"].(string)
		arr := t.x.fields[field].ty
		n := arr["len"].(int64)
		idxTy, _ := t.x.mapType(v.Index.Type())
		zero := ir.Const(ir.IntValue("0"), idxTy)
		length := ir.Const(ir.IntValue(strconv.FormatInt(n, 10)), idxTy)
		cond := ir.Binary("or", ir.BoolType(),
			ir.Binary("lt", idxTy, idx, zero),
			ir.Binary("ge", idxTy, idx, length))
		t.emit("panic_if", v.Pos(), "cond", cond,
			"message", fmt.Sprintf("runtime error: index out of range with length %d", n))
	case *ssa.Alloc:
		// Locals are declared in pass 1. Go zeroes a fresh local.
		if id, ok := t.locals[v]; ok {
			ty := t.proc.Locals[localIndex(id)].Ty
			t.emit("store_local", v.Pos(), "local", id, "value", zeroExpr(ty))
		}
	case *ssa.UnOp:
		t.unop(v)
	case *ssa.BinOp:
		t.binop(v)
	case *ssa.Convert:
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
		if id, ok := t.localOf(v.Addr); ok {
			val, ok := t.operand(v.Val, ins)
			if !ok {
				return
			}
			t.emit("store_local", v.Pos(), "local", id, "value", val)
			return
		}
		p, ok := t.place(v.Addr, ins)
		if !ok {
			if _, bad := t.badAddrs[v.Addr]; !bad {
				t.unsupported("go.unsupported.store", fmt.Sprintf("store %q to this location is not supported", v.String()), v.Pos())
			}
			return
		}
		val, ok := t.operand(v.Val, ins)
		if !ok {
			return
		}
		t.emit("store", v.Pos(), "place", p, "value", val)
	case *ssa.Call:
		t.call(v)
	case *ssa.Defer:
		callee := v.Call.StaticCallee()
		if callee != nil && callee.String() == "(*sync.Mutex).Unlock" && len(v.Call.Args) == 1 {
			if m, ok := t.mutexes[v.Call.Args[0]]; ok {
				t.emit("defer_unlock", v.Pos(), "mutex", m)
				return
			}
		}
		t.unsupported("go.unsupported.defer", fmt.Sprintf("%q: only `defer mu.Unlock()` on a receiver mutex is supported", v.String()), v.Pos())
	case *ssa.RunDefers:
		t.emit("run_defers", v.Pos())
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
		t.cur.Term = ir.Obj{"term": "jump", "target": t.edgeTarget(ins.Block(), 0), "span": t.spanOf(v.Pos())}
	case *ssa.If:
		cond, ok := t.operand(v.Cond, ins)
		if !ok {
			cond = ir.Const(ir.BoolValue(false), ir.BoolType())
		}
		t.cur.Term = ir.Obj{
			"term":        "branch",
			"cond":        cond,
			"then_target": t.edgeTarget(ins.Block(), 0),
			"else_target": t.edgeTarget(ins.Block(), 1),
			"span":        t.spanOf(v.Pos()),
		}
	case *ssa.Return:
		vals := []ir.Obj{}
		for _, r := range v.Results {
			e, ok := t.operand(r, ins)
			if !ok {
				e = ir.Const(ir.BoolValue(false), ir.BoolType())
			}
			vals = append(vals, e)
		}
		t.cur.Term = ir.Obj{"term": "return", "values": vals, "span": t.spanOf(v.Pos())}
	case *ssa.Panic:
		msg := "panic"
		if m, ok := t.panicMsgs[v.X]; ok {
			msg = m
		} else {
			t.unsupported("go.unsupported.panic-value", "panic with a non-constant value is not supported", v.Pos())
		}
		t.cur.Term = ir.Obj{"term": "panic", "message": msg, "span": t.spanOf(v.Pos())}
	default:
		t.unsupported("go.unsupported.instruction", fmt.Sprintf("instruction %q (%T) is not supported", ins.String(), ins), ins.Pos())
	}
}

func localIndex(id string) int {
	n, _ := strconv.Atoi(id[1:])
	return n
}

func zeroExpr(ty ir.Obj) ir.Obj {
	switch ty["kind"] {
	case "int":
		return ir.Const(ir.IntValue("0"), ty)
	case "bool":
		return ir.Const(ir.BoolValue(false), ty)
	default:
		return ir.Const(ir.NilError(), ty)
	}
}

func (t *fnTranslator) localOf(addr ssa.Value) (string, bool) {
	a, ok := addr.(*ssa.Alloc)
	if !ok {
		return "", false
	}
	id, ok := t.locals[a]
	return id, ok
}

func (t *fnTranslator) unop(v *ssa.UnOp) {
	dst, hasReg := t.regs[v]
	switch v.Op {
	case token.MUL: // load
		if !hasReg {
			if _, bad := t.badAddrs[v.X]; bad {
				t.place(v.X, v)
				return
			}
			t.unsupported("go.unsupported.load", fmt.Sprintf("load %q of type %s is not supported", v.String(), v.Type()), v.Pos())
			return
		}
		if id, ok := t.localOf(v.X); ok {
			t.emit("load_local", v.Pos(), "dst", dst, "local", id)
			return
		}
		if g, ok := v.X.(*ssa.Global); ok {
			if id, ok := t.x.sentinels[g]; ok {
				t.emit("let", v.Pos(), "dst", dst, "value", ir.Const(ir.ErrorValue(id), ir.ErrorType()))
				return
			}
			t.unsupported("go.unsupported.global",
				fmt.Sprintf("read of package variable %s is not supported (only error sentinels initialised once with errors.New)", g.Name()), v.Pos())
			return
		}
		p, ok := t.place(v.X, v)
		if !ok {
			if _, bad := t.badAddrs[v.X]; !bad {
				t.unsupported("go.unsupported.load", fmt.Sprintf("load %q is not supported", v.String()), v.Pos())
			}
			return
		}
		t.emit("load", v.Pos(), "dst", dst, "place", p)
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
		} else if ty["kind"] != "int" {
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
	if !hasReg || reason != "" || operandTy["kind"] == "array" {
		t.unsupported("go.unsupported.binop", fmt.Sprintf("%q on type %s is not supported", v.String(), v.X.Type()), v.Pos())
		return
	}
	if operandTy["kind"] != "int" && op != "eq" && op != "ne" {
		t.unsupported("go.unsupported.binop", fmt.Sprintf("%q on type %s is not supported", v.String(), v.X.Type()), v.Pos())
		return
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

func (t *fnTranslator) call(v *ssa.Call) {
	callee := v.Call.StaticCallee()
	if callee != nil {
		switch callee.String() {
		case "(*sync.Mutex).Lock", "(*sync.Mutex).Unlock":
			if len(v.Call.Args) == 1 {
				if m, ok := t.mutexes[v.Call.Args[0]]; ok {
					op := "lock"
					if callee.Name() == "Unlock" {
						op = "unlock"
					}
					t.emit(op, v.Pos(), "mutex", m)
					return
				}
			}
		case "errors.New":
			if msg, ok := errorsNewMessage(v); ok {
				if dst, ok := t.regs[v]; ok {
					sp := t.spanOf(v.Pos())
					id := fmt.Sprintf("errors.New@%s:%d:%d", sp.File, sp.Line, sp.Column)
					if !t.x.errorIDs[id] {
						t.x.errorIDs[id] = true
						m := msg
						t.x.mod.Errors = append(t.x.mod.Errors, ir.ErrorDecl{ID: id, Message: &m, Span: sp})
					}
					t.emit("let", v.Pos(), "dst", dst, "value", ir.Const(ir.ErrorValue(id), ir.ErrorType()))
					return
				}
			}
		}
	}
	what := v.Call.Value.String()
	if callee != nil {
		what = callee.String()
	}
	t.unsupported("go.unsupported.call",
		fmt.Sprintf("call to %s is not supported (calls are not inlined yet; supported: sync.Mutex Lock/Unlock, errors.New with a constant message)", what), v.Pos())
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
	target := ir.Target{Block: succ.Index, Moves: []ir.Move{}}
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
