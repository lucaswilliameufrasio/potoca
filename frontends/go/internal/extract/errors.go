package extract

import (
	"fmt"
	"go/constant"
	"go/token"
	"go/types"
	"strings"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// newError declares the error made by the statement at pos and returns its
// id. message is nil when it depends on run-time values.
func (t *fnTranslator) newError(maker string, message *string, pos token.Pos) string {
	sp := t.spanOf(pos)
	sp.Call = 0
	id := fmt.Sprintf("%s@%s:%d:%d", maker, sp.File, sp.Line, sp.Column)
	if !t.x.errorIDs[id] {
		t.x.errorIDs[id] = true
		t.x.mod.Errors = append(t.x.mod.Errors, ir.ErrorDecl{ID: id, Message: message, Span: sp})
	}
	return id
}

// knownError returns the constant error expression v stands for: nil or a
// sentinel. Any other error has an identity the model does not track.
func (t *fnTranslator) knownError(v ssa.Value) (ir.Obj, bool) {
	e, ok := t.expr(v)
	if !ok {
		return nil, false
	}
	if e["expr"] == "reg" {
		e, ok = t.b.sentinelRegs[e["id"].(string)]
		return e, ok
	}
	return e, e["expr"] == "const"
}

// errorsIs translates errors.Is(err, target).
func (t *fnTranslator) errorsIs(cc *ssa.CallCommon, pos token.Pos, dsts [][]string) {
	target, ok := t.knownError(cc.Args[1])
	if !ok {
		t.unsupported("go.unsupported.error-compare", "errors.Is is supported when the target is nil or an error sentinel", pos)
		return
	}
	e, ok := t.expr(cc.Args[0])
	if !ok {
		t.unsupported("go.unsupported.operand", fmt.Sprintf("the error %s is not modelled", cc.Args[0].Name()), pos)
		return
	}
	if len(dsts) == 0 {
		return
	}
	for _, dst := range dsts[0] {
		t.emit("let", pos, "dst", dst, "value", ir.ErrorIs(e, target["value"].(ir.Obj)["value"]))
	}
}

// formatArg is one element of a variadic ...any argument.
type formatArg struct {
	value ssa.Value // before its conversion to any
}

// markVarargs recognises the array the compiler builds for the variadic
// argument of a fmt.Errorf or append call and marks its instructions as part of that
// call, which translates (or reports) every element.
func (t *fnTranslator) markVarargs(v *ssa.Alloc) bool {
	if v.Comment != "varargs" {
		return false
	}
	args := map[int64]formatArg{}
	consumed := []ssa.Instruction{v}
	var slice *ssa.Slice
	for _, ref := range *v.Referrers() {
		switch r := ref.(type) {
		case *ssa.IndexAddr:
			idx, ok := r.Index.(*ssa.Const)
			if !ok || len(*r.Referrers()) != 1 {
				return false
			}
			st, ok := (*r.Referrers())[0].(*ssa.Store)
			if !ok || st.Addr != r {
				return false
			}
			val := st.Val
			switch c := st.Val.(type) {
			case *ssa.MakeInterface:
				if len(*c.Referrers()) != 1 {
					return false
				}
				consumed = append(consumed, c)
				val = c.X
			case *ssa.ChangeInterface:
				if len(*c.Referrers()) != 1 {
					return false
				}
				consumed = append(consumed, c)
				val = c.X
			}
			args[idx.Int64()] = formatArg{value: val}
			consumed = append(consumed, r, st)
		case *ssa.Slice:
			if slice != nil || len(*r.Referrers()) != 1 {
				return false
			}
			slice = r
			consumed = append(consumed, r)
		case *ssa.DebugRef:
		default:
			return false
		}
	}
	if slice == nil {
		return false
	}
	call, ok := (*slice.Referrers())[0].(*ssa.Call)
	if !ok {
		return false
	}
	builtin, _ := call.Call.Value.(*ssa.Builtin)
	isAppend := builtin != nil && builtin.Name() == "append" && call.Call.Args[0] != slice
	if callee := call.Call.StaticCallee(); !isAppend && (callee == nil || callee.String() != "fmt.Errorf") {
		return false
	}
	list := make([]formatArg, len(args))
	for i := range list {
		a, ok := args[int64(i)]
		if !ok {
			return false
		}
		list[i] = a
	}
	t.varargs[slice] = list
	for _, ins := range consumed {
		t.consumed[ins] = true
	}
	return true
}

// errorf translates fmt.Errorf with a constant format.
func (t *fnTranslator) errorf(cc *ssa.CallCommon, pos token.Pos, dsts [][]string) {
	fail := func(msg string) { t.unsupported("go.unsupported.errorf", "fmt.Errorf: "+msg, pos) }
	f, ok := cc.Args[0].(*ssa.Const)
	if !ok || f.Value == nil || f.Value.Kind() != constant.String {
		fail("the format must be a constant")
		return
	}
	format := constant.StringVal(f.Value)
	var args []formatArg
	switch s := cc.Args[1].(type) {
	case *ssa.Const: // no arguments
	case *ssa.Slice:
		if args, ok = t.varargs[s]; !ok {
			fail("the arguments could not be resolved")
			return
		}
	default:
		fail("passing a slice as arguments (args...) is not supported")
		return
	}
	verbs, ok := parseVerbs(format)
	if !ok {
		fail("explicit argument indexes and * widths are not supported")
		return
	}
	for _, a := range args {
		if why := t.runsUserCode(a.value); why != "" {
			fail(why)
			return
		}
	}
	var wrapped ssa.Value
	for i, verb := range verbs {
		if verb != 'w' {
			continue
		}
		if wrapped != nil {
			fail("more than one %w is not supported")
			return
		}
		if i >= len(args) || !types.Identical(args[i].value.Type(), errorType) {
			fail("%w needs an argument of type error")
			return
		}
		wrapped = args[i].value
	}
	// The message is known when nothing but the wrapped error is formatted.
	var message *string
	if !strings.Contains(format, "%%w") && len(args) == len(verbs) && (len(verbs) == 0 || (len(verbs) == 1 && wrapped != nil && strings.Count(format, "%w") == 1)) {
		m := strings.ReplaceAll(format, "%%", "%")
		if !strings.Contains(strings.ReplaceAll(format, "%%", ""), "%") || wrapped != nil {
			message = &m
		}
	}
	id := t.newError("fmt.Errorf", message, pos)
	value := ir.Const(ir.ErrorValue(id), ir.ErrorType())
	if wrapped != nil {
		inner, ok := t.expr(wrapped)
		if !ok {
			fail("the wrapped error is not modelled")
			return
		}
		value = ir.ErrorWrap(id, inner)
	}
	if len(dsts) == 0 {
		return
	}
	for _, dst := range dsts[0] {
		t.emit("let", pos, "dst", dst, "value", value)
	}
}

// parseVerbs lists the verbs of a format in argument order.
func parseVerbs(format string) ([]byte, bool) {
	var out []byte
	for i := 0; i < len(format); i++ {
		if format[i] != '%' {
			continue
		}
		i++
		for i < len(format) && strings.IndexByte("+-# 0123456789.", format[i]) >= 0 {
			i++
		}
		if i >= len(format) {
			// No verb: Go prints that in the message, which is then not known.
			return append(out, 0), true
		}
		switch format[i] {
		case '%':
		case '*', '[':
			return nil, false
		default:
			out = append(out, format[i])
		}
	}
	return out, true
}

// runsUserCode explains why formatting v could run code of the program or
// read shared state, or returns "".
func (t *fnTranslator) runsUserCode(v ssa.Value) string {
	typ := v.Type()
	if types.Identical(typ, errorType) {
		if _, ok := t.expr(v); !ok {
			return fmt.Sprintf("the error %s is not modelled", v.Name())
		}
		return "" // every modelled error comes from errors.New or fmt.Errorf
	}
	if _, basic := typ.Underlying().(*types.Basic); !basic {
		return fmt.Sprintf("formatting a %s is not supported (only integers, booleans, strings and errors)", types.TypeString(typ, t.x.qualifier))
	}
	ms := t.x.spkg.Prog.MethodSets.MethodSet(typ)
	for _, m := range []string{"Error", "String", "Format", "GoString"} {
		if ms.Lookup(nil, m) != nil {
			return fmt.Sprintf("formatting a %s would call its %s method, which is not supported", types.TypeString(typ, t.x.qualifier), m)
		}
	}
	return ""
}
