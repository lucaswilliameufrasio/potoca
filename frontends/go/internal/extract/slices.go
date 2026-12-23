package extract

import (
	"fmt"
	"go/token"
	"go/types"
	"reflect"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// Slices follow ADR 0012: values are views of arrays in a heap, and each
// element read or written is its own operation.

var intTy = ir.IntType(64, true, "")

func intConst(n int64) ir.Obj { return ir.Const(ir.IntValue(fmt.Sprint(n)), intTy) }
func lenOf(s ir.Obj) ir.Obj   { return ir.Unary("len", intTy, s) }
func capOf(s ir.Obj) ir.Obj   { return ir.Unary("cap", intTy, s) }

// hasRef reports whether values of the type refer to the heap.
func hasRef(ty ir.Obj) bool {
	switch ty["kind"] {
	case "slice", "map":
		return true
	case "array":
		return hasRef(ty["elem"].(ir.Obj))
	case "struct":
		for _, f := range ty["fields"].([]ir.StructField) {
			if hasRef(f.Ty) {
				return true
			}
		}
	}
	return false
}

// refKind names what a value of a type that refers to the heap is.
func refKind(ty ir.Obj) string {
	if ty["kind"] == "map" {
		return "map"
	}
	return "slice"
}

// sliceType maps []elem.
func (x *extractor) sliceType(t types.Type, elem types.Type) (ir.Obj, string) {
	ty, reason := x.mapType(elem)
	switch {
	case reason != "":
		return nil, reason
	case ty["kind"] == "error":
		return nil, fmt.Sprintf("type %s is not supported (errors inside slices are not)", t)
	case hasRef(ty):
		return nil, fmt.Sprintf("type %s is not supported (slices and maps inside slices are not)", t)
	}
	return ir.SliceType(ty), ""
}

// growSizes[n] is the capacity the Go runtime gives a new array meant for n
// elements. The runtime of this program is asked, because the language leaves
// the choice open.
func growSizes(elem types.Type) []int {
	const max = 64 // twice the largest model.max_len
	st := reflect.SliceOf(layout(elem))
	out := make([]int, max+1)
	for n := 1; n <= max; n++ {
		v := reflect.New(st).Elem()
		v.Grow(n)
		out[n] = v.Cap()
	}
	return out
}

// layout builds a type with the same size and pointers as t.
func layout(t types.Type) reflect.Type {
	switch u := t.Underlying().(type) {
	case *types.Basic:
		kinds := map[types.BasicKind]reflect.Type{
			types.Bool: reflect.TypeFor[bool](), types.String: reflect.TypeFor[string](),
			types.Int: reflect.TypeFor[int](), types.Uint: reflect.TypeFor[uint](), types.Uintptr: reflect.TypeFor[uintptr](),
			types.Int8: reflect.TypeFor[int8](), types.Uint8: reflect.TypeFor[uint8](),
			types.Int16: reflect.TypeFor[int16](), types.Uint16: reflect.TypeFor[uint16](),
			types.Int32: reflect.TypeFor[int32](), types.Uint32: reflect.TypeFor[uint32](),
			types.Int64: reflect.TypeFor[int64](), types.Uint64: reflect.TypeFor[uint64](),
			types.Float32: reflect.TypeFor[float32](), types.Float64: reflect.TypeFor[float64](),
			types.Complex64: reflect.TypeFor[complex64](), types.Complex128: reflect.TypeFor[complex128](),
		}
		if k, ok := kinds[u.Kind()]; ok {
			return k
		}
	case *types.Array:
		return reflect.ArrayOf(int(u.Len()), layout(u.Elem()))
	case *types.Struct:
		fields := make([]reflect.StructField, u.NumFields())
		for i := range fields {
			fields[i] = reflect.StructField{Name: fmt.Sprintf("F%d", i), Type: layout(u.Field(i).Type())}
		}
		return reflect.StructOf(fields)
	case *types.Interface:
		return reflect.TypeFor[any]()
	case *types.Slice:
		return reflect.TypeFor[[]byte]()
	}
	return reflect.TypeFor[*byte]() // pointers, maps, channels and functions
}

// slicedArray reports whether v is an array that is only reached through
// slices and element addresses, as in []T{...} and variadic calls.
func slicedArray(v *ssa.Alloc) bool {
	if _, ok := v.Type().(*types.Pointer).Elem().Underlying().(*types.Array); !ok {
		return false
	}
	for _, ref := range *v.Referrers() {
		if _, ok := ref.(*ssa.Slice); ok {
			return true
		}
	}
	return false
}

// temp declares a register that no SSA value has.
func (t *fnTranslator) temp(ty ir.Obj) string {
	t.b.temps++
	id := fmt.Sprintf("x%d", t.b.temps)
	t.addRegister(id, ty)
	return id
}

func (t *fnTranslator) let(ty ir.Obj, value ir.Obj, pos token.Pos) ir.Obj {
	id := t.temp(ty)
	t.emit("let", pos, "dst", id, "value", value)
	return ir.Reg(id)
}

func (t *fnTranslator) jump(to *ir.Block, pos token.Pos, moves ...ir.Move) {
	t.b.cur.Term = ir.Obj{"term": "jump", "target": blockTarget(to, moves), "span": t.spanOf(pos)}
}

func (t *fnTranslator) branch(cond ir.Obj, yes, no *ir.Block, pos token.Pos) {
	t.b.cur.Term = ir.Obj{
		"term": "branch", "cond": cond, "span": t.spanOf(pos),
		"then_target": blockTarget(yes, nil), "else_target": blockTarget(no, nil),
	}
}

func blockTarget(b *ir.Block, moves []ir.Move) ir.Target {
	if moves == nil {
		moves = []ir.Move{}
	}
	return ir.Target{Block: b.ID, Moves: moves}
}

func (t *fnTranslator) loadElem(s, i ir.Obj, ty ir.Obj, pos token.Pos) ir.Obj {
	return t.gather(ty, func(leafTy ir.Obj, leaf []ir.Obj) ir.Obj {
		reg := t.temp(leafTy)
		t.emit("load", pos, "dst", reg, "place", ir.ElemPlace(s, i, leaf))
		return ir.Reg(reg)
	}, nil)
}

func (t *fnTranslator) storeElem(s, i, val ir.Obj, ty ir.Obj, pos token.Pos) {
	t.gather(ty, func(leafTy ir.Obj, leaf []ir.Obj) ir.Obj {
		t.emit("store", pos, "place", ir.ElemPlace(s, i, leaf), "value", part(val, leafTy, leaf))
		return nil
	}, nil)
}

// part selects a leaf of a value.
func part(val, leafTy ir.Obj, leaf []ir.Obj) ir.Obj {
	switch {
	case len(leaf) == 0:
		return val
	case val["expr"] == "const": // a constant struct or array is the zero value
		return ir.Const(zeroValue(leafTy), leafTy)
	}
	return ir.Project(val, leaf)
}

// copyElems copies n elements of src to dst[at:], one at a time and in the
// direction that is right when the two overlap (Go's memmove).
func (t *fnTranslator) copyElems(dst, at, src, n ir.Obj, ty ir.Obj, pos token.Pos) {
	boolTy := ir.BoolType()
	i, step, left := t.temp(intTy), t.temp(intTy), t.temp(intTy)
	fwd, back, head, body, done := t.b.newBlock(), t.b.newBlock(), t.b.newBlock(), t.b.newBlock(), t.b.newBlock()
	overlaps := ir.Binary("and", boolTy,
		ir.Binary("eq", intTy, ir.Unary("array_id", intTy, dst), ir.Unary("array_id", intTy, src)),
		ir.Binary("gt", intTy, ir.Binary("add", intTy, ir.Unary("offset", intTy, dst), at), ir.Unary("offset", intTy, src)))
	t.branch(overlaps, back, fwd, pos)
	t.b.cur = fwd
	t.jump(head, pos, ir.Move{Dst: i, Value: intConst(0)}, ir.Move{Dst: step, Value: intConst(1)}, ir.Move{Dst: left, Value: n})
	t.b.cur = back
	t.jump(head, pos, ir.Move{Dst: i, Value: ir.Binary("sub", intTy, n, intConst(1))}, ir.Move{Dst: step, Value: intConst(-1)}, ir.Move{Dst: left, Value: n})
	t.b.cur = head
	t.branch(ir.Binary("gt", intTy, ir.Reg(left), intConst(0)), body, done, pos)
	t.b.cur = body
	val := t.loadElem(src, ir.Reg(i), ty, pos)
	t.storeElem(dst, ir.Binary("add", intTy, at, ir.Reg(i)), val, ty, pos)
	t.jump(head, pos,
		ir.Move{Dst: i, Value: ir.Binary("add", intTy, ir.Reg(i), ir.Reg(step))},
		ir.Move{Dst: left, Value: ir.Binary("sub", intTy, ir.Reg(left), intConst(1))})
	t.b.cur = done
}

// elemType returns the Go and IR element types of a slice value whose
// elements can be copied.
func (t *fnTranslator) elemType(v ssa.Value, pos token.Pos) (ir.Obj, types.Type, bool) {
	st, ok := v.Type().Underlying().(*types.Slice)
	if !ok {
		t.unsupported("go.unsupported.string", fmt.Sprintf("copying from a %s is not supported", v.Type()), pos)
		return nil, nil, false
	}
	ty, reason := t.x.mapType(st)
	if reason != "" {
		t.unsupported("go.unsupported.slice", reason, pos)
		return nil, nil, false
	}
	elem := ty["elem"].(ir.Obj)
	return elem, st.Elem(), t.copyable(st.Elem(), elem, pos)
}

// builtin translates len, append, copy and delete.
func (t *fnTranslator) builtin(name string, cc *ssa.CallCommon, pos token.Pos, dsts [][]string) {
	val := func(v ssa.Value) (ir.Obj, bool) {
		e, ok := t.expr(v)
		if !ok {
			t.unsupported("go.unsupported.operand", fmt.Sprintf("%s: %s of type %s is not modelled", name, v.Name(), v.Type()), pos)
		}
		return e, ok
	}
	assign := func(e ir.Obj) {
		if len(dsts) > 0 {
			for _, dst := range dsts[0] {
				t.emit("let", pos, "dst", dst, "value", e)
			}
		}
	}
	switch name {
	case "len":
		if _, ok := cc.Args[0].Type().Underlying().(*types.Map); ok {
			if m, ok := val(cc.Args[0]); ok && len(dsts) > 0 && len(dsts[0]) > 0 {
				t.emit("map_len", pos, "dst", dsts[0][0], "map", m)
				t.copies(dsts[0][0], dsts[0][1:], pos)
			}
			return
		}
		if _, ok := cc.Args[0].Type().Underlying().(*types.Slice); !ok {
			t.unsupported("go.unsupported.call", fmt.Sprintf("len of a %s is not supported", cc.Args[0].Type()), pos)
			return
		}
		if s, ok := val(cc.Args[0]); ok {
			assign(lenOf(s))
		}
	case "append":
		elem, goElem, ok := t.elemType(cc.Args[0], pos)
		if !ok {
			return
		}
		s, ok := val(cc.Args[0])
		if !ok {
			return
		}
		if len(cc.Args) == 1 {
			assign(s)
			return
		}
		var items []ir.Obj
		var more, n ir.Obj
		if sl, ok := cc.Args[1].(*ssa.Slice); ok && t.varargs[sl] != nil {
			for _, a := range t.varargs[sl] {
				e, ok := val(a.value)
				if !ok {
					return
				}
				items = append(items, e)
			}
			n = intConst(int64(len(items)))
		} else {
			if _, _, ok := t.elemType(cc.Args[1], pos); !ok {
				return
			}
			if more, ok = val(cc.Args[1]); !ok {
				return
			}
			n = lenOf(more)
		}
		t.x.assumeGrowth()
		sliceTy := ir.SliceType(elem)
		old := t.let(intTy, lenOf(s), pos)
		need := t.let(intTy, ir.Binary("add", intTy, old, n), pos)
		t.emit("bound", pos, "len", need)
		res := t.temp(sliceTy)
		fits, grow, join := t.b.newBlock(), t.b.newBlock(), t.b.newBlock()
		t.branch(ir.Binary("le", intTy, need, capOf(s)), fits, grow, pos)
		t.b.cur = fits
		t.jump(join, pos, ir.Move{Dst: res, Value: ir.Reslice(s, intConst(0), need, capOf(s))})
		t.b.cur = grow
		moved := t.temp(sliceTy)
		t.emit("make_slice", pos, "dst", moved, "elem", elem, "len", need, "cap", ir.GrowCap(capOf(s), need, growSizes(goElem)))
		t.copyElems(ir.Reg(moved), intConst(0), s, old, elem, pos)
		t.jump(join, pos, ir.Move{Dst: res, Value: ir.Reg(moved)})
		t.b.cur = join
		for i, e := range items {
			t.storeElem(ir.Reg(res), ir.Binary("add", intTy, old, intConst(int64(i))), e, elem, pos)
		}
		if more != nil {
			t.copyElems(ir.Reg(res), old, more, n, elem, pos)
		}
		assign(ir.Reg(res))
	case "copy":
		elem, _, ok := t.elemType(cc.Args[0], pos)
		if !ok {
			return
		}
		if _, _, ok := t.elemType(cc.Args[1], pos); !ok {
			return
		}
		dst, ok1 := val(cc.Args[0])
		src, ok2 := val(cc.Args[1])
		if !ok1 || !ok2 {
			return
		}
		n := t.temp(intTy)
		short, long, join := t.b.newBlock(), t.b.newBlock(), t.b.newBlock()
		t.branch(ir.Binary("lt", intTy, lenOf(src), lenOf(dst)), short, long, pos)
		t.b.cur = short
		t.jump(join, pos, ir.Move{Dst: n, Value: lenOf(src)})
		t.b.cur = long
		t.jump(join, pos, ir.Move{Dst: n, Value: lenOf(dst)})
		t.b.cur = join
		t.copyElems(dst, intConst(0), src, ir.Reg(n), elem, pos)
		assign(ir.Reg(n))
	case "delete":
		m, ok1 := val(cc.Args[0])
		key, ok2 := val(cc.Args[1])
		if ok1 && ok2 {
			t.emit("map_delete", pos, "map", m, "key", key)
		}
	case "cap":
		t.unsupported("go.unsupported.call", "cap is not supported: Go does not specify the capacity append gives", pos)
	default:
		t.unsupported("go.unsupported.call", fmt.Sprintf("builtin %s is not supported", name), pos)
	}
}

// makeSlice translates make([]T, len, cap).
func (t *fnTranslator) makeSlice(v *ssa.MakeSlice) {
	dst, ok := t.regs[v]
	if !ok {
		_, reason := t.x.mapType(v.Type())
		t.unsupported("go.unsupported.slice", "make: "+reason, v.Pos())
		return
	}
	n, ok1 := t.operand(v.Len, v)
	c, ok2 := t.operand(v.Cap, v)
	if !ok1 || !ok2 {
		return
	}
	ty, _ := t.x.mapType(v.Type())
	t.emit("panic_if", v.Pos(), "cond", ir.Binary("lt", intTy, n, intConst(0)),
		"message", "runtime error: makeslice: len out of range")
	t.emit("panic_if", v.Pos(), "cond", ir.Binary("lt", intTy, c, n),
		"message", "runtime error: makeslice: cap out of range")
	t.emit("bound", v.Pos(), "len", c)
	t.emit("make_slice", v.Pos(), "dst", dst, "elem", ty["elem"], "len", n, "cap", c)
}

// reslice translates x[low:high:max] on slices and on sliced arrays.
func (t *fnTranslator) reslice(v *ssa.Slice) {
	dst, ok := t.regs[v]
	if !ok {
		_, reason := t.x.mapType(v.Type())
		t.unsupported("go.unsupported.slice", fmt.Sprintf("%q: %s", v.String(), reason), v.Pos())
		return
	}
	var s ir.Obj
	switch v.X.Type().Underlying().(type) {
	case *types.Slice:
		if s, ok = t.operand(v.X, v); !ok {
			return
		}
	case *types.Pointer:
		a := t.resolve(v.X)
		if a == nil || a.slice == nil || a.index != nil {
			t.unsupported("go.unsupported.slice", fmt.Sprintf("%q: slicing an array that is not a fresh local one is not supported (the slice would alias it)", v.String()), v.Pos())
			return
		}
		s = a.slice
	default:
		t.unsupported("go.unsupported.string", fmt.Sprintf("%q: slicing a string is not supported (strings are opaque)", v.String()), v.Pos())
		return
	}
	bound := func(x ssa.Value, otherwise ir.Obj) (ir.Obj, bool) {
		if x == nil {
			return otherwise, true
		}
		return t.operand(x, v)
	}
	low, ok1 := bound(v.Low, intConst(0))
	high, ok2 := bound(v.High, lenOf(s))
	max, ok3 := bound(v.Max, capOf(s))
	if !ok1 || !ok2 || !ok3 {
		return
	}
	if v.Low != nil || v.High != nil || v.Max != nil {
		boolTy := ir.BoolType()
		bad := ir.Binary("or", boolTy,
			ir.Binary("or", boolTy, ir.Binary("lt", intTy, low, intConst(0)), ir.Binary("gt", intTy, low, high)),
			ir.Binary("or", boolTy, ir.Binary("gt", intTy, high, max), ir.Binary("gt", intTy, max, capOf(s))))
		t.emit("panic_if", v.Pos(), "cond", bad, "message", "runtime error: slice bounds out of range")
	}
	if v.High != nil && v.Max == nil {
		t.x.assumeGrowth() // x[:n] may reach into the spare capacity
	}
	t.emit("let", v.Pos(), "dst", dst, "value", ir.Reslice(s, low, high, max))
}

func (x *extractor) assumeGrowth() {
	x.assume("go.assumption.append",
		"assumes append picks the capacities of the Go runtime the frontend was built with; the language does not specify them")
}

// assume records an assumption once.
func (x *extractor) assume(code, msg string) {
	if x.assumed[msg] {
		return
	}
	x.assumed[msg] = true
	x.diag(code, "note", msg, x.mod.State.Span, "")
}
