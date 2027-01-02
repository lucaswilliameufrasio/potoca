package extract

import (
	"fmt"
	"go/token"
	"go/types"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// time.Time is an instant and time.Duration a length of time (ADR 0020). The
// model counts both in steps of a clock, so a duration is not an integer: the
// operations that would show its nanoseconds are reported.

// timeType returns "Time" or "Duration" for those types of package time.
func timeType(t types.Type) string {
	n, ok := types.Unalias(t).(*types.Named)
	if !ok || n.Obj().Pkg() == nil || n.Obj().Pkg().Path() != "time" {
		return ""
	}
	if name := n.Obj().Name(); name == "Time" || name == "Duration" {
		return name
	}
	return ""
}

// holdsTime reports whether == on the type would compare a time.Time.
func holdsTime(ty ir.Obj) bool {
	switch ty["kind"] {
	case "time":
		return true
	case "array":
		return holdsTime(ty["elem"].(ir.Obj))
	case "struct":
		for _, f := range ty["fields"].([]ir.StructField) {
			if holdsTime(f.Ty) {
				return true
			}
		}
	}
	return false
}

// timeCall translates the functions of package time that only compute on
// instants, and time.Now.
func (t *fnTranslator) timeCall(callee *ssa.Function, cc *ssa.CallCommon, pos token.Pos, dsts [][]string) bool {
	if callee.Pkg == nil || callee.Pkg.Pkg.Path() != "time" {
		return false
	}
	var res []string
	if len(dsts) > 0 {
		res = dsts[0]
	}
	timeTy, spanTy := ir.TimeType(), ir.DurationType()
	args := func() ([]ir.Obj, bool) {
		out := make([]ir.Obj, 0, 2)
		for _, v := range cc.Args {
			e, ok := t.expr(v)
			if !ok {
				t.unsupported("go.unsupported.time", fmt.Sprintf("%s: argument %s is not modelled", callee, v.Name()), pos)
				return nil, false
			}
			out = append(out, e)
		}
		return out, true
	}
	now := func() ir.Obj {
		id := t.temp(timeTy)
		t.emit("now", pos, "dst", id)
		return ir.Reg(id)
	}
	set := func(value ir.Obj) {
		for _, r := range res {
			t.emit("let", pos, "dst", r, "value", value)
		}
	}
	name := callee.String()
	if name == "time.Now" {
		dst, more := t.first(res, timeTy)
		t.emit("now", pos, "dst", dst)
		t.copies(dst, more, pos)
		return true
	}
	compare := map[string]string{
		"(time.Time).Before": "lt", "(time.Time).After": "gt", "(time.Time).Equal": "eq",
	}
	switch name {
	case "(time.Time).Before", "(time.Time).After", "(time.Time).Equal",
		"(time.Time).Add", "(time.Time).Sub", "(time.Time).IsZero",
		"(time.Time).UTC", "(time.Time).Local", "time.Since", "time.Until":
	default:
		return false
	}
	a, ok := args()
	if !ok {
		return true
	}
	switch name {
	case "(time.Time).Add":
		set(ir.Binary("time_add", timeTy, a[0], a[1]))
	case "(time.Time).Sub":
		set(ir.Binary("time_sub", spanTy, a[0], a[1]))
	case "(time.Time).IsZero":
		set(ir.Binary("eq", timeTy, a[0], ir.Const(ir.ZeroTime(), timeTy)))
	case "(time.Time).UTC", "(time.Time).Local":
		set(a[0]) // the same instant: the time zone is not modelled
	case "time.Since":
		set(ir.Binary("time_sub", spanTy, now(), a[0]))
	case "time.Until":
		set(ir.Binary("time_sub", spanTy, a[0], now()))
	default:
		set(ir.Binary(compare[name], timeTy, a[0], a[1]))
	}
	return true
}

func isDuration(v ssa.Value) bool { return timeType(v.Type()) == "Duration" }

// converted returns the integer that v, a time.Duration, was made from.
func converted(v ssa.Value) (ssa.Value, bool) {
	var x ssa.Value
	switch v := v.(type) {
	case *ssa.Convert:
		x = v.X
	case *ssa.ChangeType:
		x = v.X
	default:
		return nil, false
	}
	b, ok := x.Type().Underlying().(*types.Basic)
	return x, ok && b.Info()&types.IsInteger != 0 && !isDuration(x)
}

// scalarDuration reports whether v is a plain number that only has the type
// time.Duration: an integer on its way to a product, like the first operand of
// time.Duration(n) * time.Second, or a ratio on its way to an integer, like
// int(d / time.Second).
func (t *fnTranslator) scalarDuration(v ssa.Value) bool {
	if !isDuration(v) {
		return false
	}
	if _, ok := converted(v); ok {
		for _, r := range *v.Referrers() {
			if _, ok := r.(*ssa.DebugRef); ok {
				continue
			}
			b, ok := r.(*ssa.BinOp)
			if !ok || b.Op != token.MUL || (b.X == v) == (b.Y == v) {
				return false
			}
			other := b.Y
			if other == v {
				other = b.X
			}
			if _, both := converted(other); both {
				return false
			}
		}
		return true
	}
	b, ok := v.(*ssa.BinOp)
	if !ok || b.Op != token.QUO || len(*v.Referrers()) == 0 {
		return false
	}
	if _, ok := b.Y.(*ssa.Const); !ok {
		return false
	}
	for _, r := range *v.Referrers() {
		switch r := r.(type) {
		case *ssa.Convert:
			if b, ok := r.Type().Underlying().(*types.Basic); !ok || b.Info()&types.IsInteger == 0 || isDuration(r) {
				return false
			}
		case *ssa.ChangeType:
			if isDuration(r) {
				return false
			}
		case *ssa.DebugRef:
		default:
			return false
		}
	}
	return true
}

// durationConversion translates conversions from and to time.Duration, and
// reports whether v is one.
func (t *fnTranslator) durationConversion(v ssa.Value, x ssa.Value) bool {
	to, from := isDuration(v), isDuration(x)
	if !to && !from {
		return false
	}
	ins := v.(ssa.Instruction)
	dst, ok := t.regs[v]
	switch {
	case !ok:
		t.unsupported("go.unsupported.time", fmt.Sprintf("conversion %q is not supported", v.String()), v.Pos())
		return true
	case to && from:
	case to && t.scalarDuration(v):
	case from && t.scalarDuration(x):
	case to:
		t.unsupported("go.unsupported.time",
			"an integer converted to time.Duration is only supported as a factor, as in time.Duration(n) * time.Second", v.Pos())
		return true
	default:
		t.unsupported("go.unsupported.time",
			fmt.Sprintf("converting a time.Duration to %s is only supported after dividing it by a constant, as in int(d / time.Second)", v.Type()), v.Pos())
		return true
	}
	e, ok := t.operand(x, ins)
	if !ok {
		return true
	}
	if !to || !from {
		target := ir.IntType(64, true, "")
		if !to {
			ty, reason := t.x.mapType(v.Type())
			if reason != "" {
				t.unsupported("go.unsupported.time", reason, v.Pos())
				return true
			}
			target = ty
		}
		e = ir.Convert(target, e)
	}
	t.emit("let", v.Pos(), "dst", dst, "value", e)
	return true
}

// durationOp translates products and quotients of durations. Go writes both
// operands as durations, but one of them is a number.
func (t *fnTranslator) durationOp(op string, v *ssa.BinOp) {
	fail := func(why string) {
		t.unsupported("go.unsupported.time", fmt.Sprintf("%q: %s", v.String(), why), v.Pos())
	}
	number := func(c *ssa.Const) ir.Obj {
		return ir.Const(ir.IntValue(c.Value.ExactString()), ir.IntType(64, true, ""))
	}
	dst, ok := t.regs[v]
	if !ok {
		fail("this duration is not modelled")
		return
	}
	x, y := v.X, v.Y
	switch op {
	case "mul":
		if t.scalarDuration(y) {
			x, y = y, x
		}
		var factor ir.Obj
		if t.scalarDuration(x) {
			if factor, ok = t.operand(x, v); !ok {
				return
			}
		} else {
			if _, isConst := y.(*ssa.Const); isConst {
				x, y = y, x
			}
			c, isConst := x.(*ssa.Const)
			if !isConst {
				fail("multiplying two durations is not supported, only a duration and an integer")
				return
			}
			factor = number(c)
		}
		if d, ok := t.operand(y, v); ok {
			t.emit("let", v.Pos(), "dst", dst, "value", ir.Binary("mul", ir.DurationType(), d, factor))
		}
	case "div":
		c, isConst := y.(*ssa.Const)
		d, ok := t.operand(x, v)
		switch {
		case !ok:
		case !isConst:
			fail("a duration can only be divided by a constant")
		case t.scalarDuration(v):
			by, _ := t.constExpr(c)
			t.emit("let", v.Pos(), "dst", dst, "value", ir.Binary("time_ratio", ir.IntType(64, true, ""), d, by))
		default:
			t.emit("let", v.Pos(), "dst", dst, "value", ir.Binary("div", ir.DurationType(), d, number(c)))
		}
	default:
		fail("the remainder of a duration is not supported")
	}
}
