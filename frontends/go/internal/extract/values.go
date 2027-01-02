package extract

import (
	"fmt"
	"go/token"
	"go/types"
	"strconv"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// maxCopyLeaves bounds the steps one struct or array copy expands to.
const maxCopyLeaves = 64

// incomplete explains why a value of type t cannot be copied or compared as a
// whole: some part of it is not modelled. Empty means it can.
func (x *extractor) incomplete(t types.Type) string {
	if timeType(t) != "" {
		return ""
	}
	switch u := t.Underlying().(type) {
	case *types.Array:
		return x.incomplete(u.Elem())
	case *types.Slice:
		return x.incomplete(u.Elem())
	case *types.Map:
		return x.incomplete(u.Elem())
	case *types.Struct:
		for i := 0; i < u.NumFields(); i++ {
			f := u.Field(i)
			if f.Name() == "_" {
				continue // cannot be read, and == ignores it
			}
			if _, reason := x.mapField(f); reason != "" {
				return fmt.Sprintf("field %s is not modelled: %s", f.Name(), reason)
			}
			if r := x.incomplete(f.Type()); r != "" {
				return fmt.Sprintf("in field %s, %s", f.Name(), r)
			}
		}
	}
	return ""
}

// mapField maps the type of a field of a nested struct.
func (x *extractor) mapField(f *types.Var) (ir.Obj, string) {
	if isMutex(f.Type()) || syncType(f.Type()) == "RWMutex" {
		return nil, "a mutex inside a nested struct is not supported"
	}
	ty, reason := x.mapType(f.Type())
	if reason == "" && ty["kind"] == "error" {
		return nil, "errors inside structs are not supported"
	}
	return ty, reason
}

// structType maps a struct. Fields that cannot be modelled are left out:
// using one is reported at the use, and so is copying the struct.
func (x *extractor) structType(name string, s *types.Struct) ir.Obj {
	fields := []ir.StructField{}
	for i := 0; i < s.NumFields(); i++ {
		f := s.Field(i)
		if f.Name() == "_" {
			continue
		}
		if ty, reason := x.mapField(f); reason == "" {
			fields = append(fields, ir.StructField{Name: f.Name(), Ty: ty})
		}
	}
	return ir.StructType(name, fields)
}

// inMainModule reports whether the package was loaded from source.
func (x *extractor) inMainModule(p *types.Package) bool {
	if p == nil || p == x.pkg.Types {
		return true
	}
	for _, d := range x.prog.Deps {
		if d.Types == p {
			return true
		}
	}
	return false
}

// zeroValue is the zero value of an IR type.
func zeroValue(ty ir.Obj) ir.Obj {
	switch ty["kind"] {
	case "int":
		return ir.IntValue("0")
	case "bool":
		return ir.BoolValue(false)
	case "time":
		return ir.ZeroTime()
	case "duration":
		return ir.DurationValue("0")
	case "string":
		return ir.StringValue("")
	case "slice":
		return ir.NilSlice()
	case "map":
		return ir.NilMap()
	case "array":
		n := ty["len"].(int64)
		items := make([]ir.Obj, n)
		for i := range items {
			items[i] = zeroValue(ty["elem"].(ir.Obj))
		}
		return ir.ArrayValue(items)
	case "struct":
		fields := map[string]ir.Obj{}
		for _, f := range ty["fields"].([]ir.StructField) {
			fields[f.Name] = zeroValue(f.Ty)
		}
		return ir.StructValue(fields)
	default:
		return ir.NilError()
	}
}

func isAggregate(ty ir.Obj) bool { return ty["kind"] == "array" || ty["kind"] == "struct" }

func leafCount(ty ir.Obj) int64 {
	switch ty["kind"] {
	case "array":
		n := ty["len"].(int64)
		if n == 0 {
			return 0
		}
		if n > maxCopyLeaves {
			return n
		}
		return n * leafCount(ty["elem"].(ir.Obj))
	case "struct":
		var n int64
		for _, f := range ty["fields"].([]ir.StructField) {
			n += leafCount(f.Ty)
		}
		return n
	}
	return 1
}

// step is one projection of an address: a struct field or an array element.
type step struct {
	field string
	// index is evaluated by owner, the translator of the function that
	// computed the address.
	index ssa.Value
	owner *fnTranslator
}

func (a *address) extend(s step) *address {
	b := *a
	b.path = append(append([]step(nil), a.path...), s)
	return &b
}

// irPath evaluates the projections of an address.
func (t *fnTranslator) irPath(a *address, ins ssa.Instruction) ([]ir.Obj, bool) {
	out := []ir.Obj{}
	for _, s := range a.path {
		if s.index == nil {
			out = append(out, ir.FieldStep(s.field))
			continue
		}
		idx, ok := s.owner.operand(s.index, ins)
		if !ok {
			return nil, false
		}
		out = append(out, ir.IndexStep(idx))
	}
	return out, true
}

// fieldAddr classifies &x.f.
func (t *fnTranslator) fieldAddr(v *ssa.FieldAddr) *address {
	base := t.resolve(v.X)
	f := v.X.Type().Underlying().(*types.Pointer).Elem().Underlying().(*types.Struct).Field(v.Field)
	switch {
	case base == nil:
		return &address{loose: true, bad: fmt.Sprintf("field %s belongs to something other than the receiver or a local variable", f.Name())}
	case base.bad != "":
		return base
	case base.root:
		info := t.x.fields[f.Name()]
		switch {
		case info.group:
			return &address{group: f.Name()}
		case info.mutex:
			return &address{mutex: f.Name(), rw: info.rw}
		case info.reason != "":
			return &address{bad: fmt.Sprintf("field %s is not modelled: %s", f.Name(), info.reason)}
		}
		return &address{field: f.Name()}
	case base.field == "" && base.local == "" && base.index == nil:
		return &address{bad: fmt.Sprintf("field %s of this pointer is not supported", f.Name())}
	}
	if _, reason := t.x.mapField(f); reason != "" {
		return &address{bad: fmt.Sprintf("field %s is not modelled: %s", f.Name(), reason)}
	}
	return base.extend(step{field: f.Name()})
}

// indexAddr classifies &x[i].
func (t *fnTranslator) indexAddr(v *ssa.IndexAddr) *address {
	if _, ok := v.X.Type().Underlying().(*types.Slice); ok {
		s, ok := t.expr(v.X)
		if !ok {
			if a := t.resolve(v.X); a != nil && a.bad != "" {
				return a
			}
			_, reason := t.x.mapType(v.X.Type())
			return &address{bad: fmt.Sprintf("slice %s is not modelled: %s", v.X.Name(), reason)}
		}
		return &address{slice: s, index: v.Index, owner: t}
	}
	base := t.resolve(v.X)
	if base != nil && base.bad != "" {
		return base
	}
	if base != nil && base.slice != nil && base.index == nil {
		return &address{slice: base.slice, index: v.Index, owner: t}
	}
	p, isPtr := v.X.Type().Underlying().(*types.Pointer)
	loose := base == nil
	if !isPtr || base == nil || (base.field == "" && base.local == "" && base.slice == nil) {
		return &address{loose: loose, bad: "indexing is only supported on arrays held by the receiver or a local variable"}
	}
	if _, isArray := p.Elem().Underlying().(*types.Array); !isArray {
		return &address{bad: "indexing is only supported on arrays"}
	}
	return base.extend(step{index: v.Index, owner: t})
}

// boundsCheck emits Go's index check for an array of n elements.
func (t *fnTranslator) boundsCheck(index ssa.Value, n int64, ins ssa.Instruction) (ir.Obj, bool) {
	idx, ok := t.operand(index, ins)
	if !ok {
		return nil, false
	}
	idxTy, _ := t.x.mapType(index.Type())
	length := ir.Const(ir.IntValue(strconv.FormatInt(n, 10)), idxTy)
	t.checkIndex(idx, length, idxTy, fmt.Sprintf(" with length %d", n), ins)
	return idx, true
}

func (t *fnTranslator) checkIndex(idx, length, idxTy ir.Obj, detail string, ins ssa.Instruction) {
	zero := ir.Const(ir.IntValue("0"), idxTy)
	cond := ir.Binary("or", ir.BoolType(),
		ir.Binary("lt", idxTy, idx, zero),
		ir.Binary("ge", idxTy, idx, length))
	t.emit("panic_if", ins.Pos(), "cond", cond,
		"message", "runtime error: index out of range"+detail)
}

// copyable reports a copy of a value that is too large or not completely
// modelled.
func (t *fnTranslator) copyable(goType types.Type, ty ir.Obj, pos token.Pos) bool {
	if !isAggregate(ty) {
		return true
	}
	if r := t.x.incomplete(goType); r != "" {
		t.unsupported("go.unsupported.copy", fmt.Sprintf("copying a whole %s is not supported: %s", types.TypeString(goType, t.x.qualifier), r), pos)
		return false
	}
	if n := leafCount(ty); n > maxCopyLeaves {
		t.unsupported("go.unsupported.copy",
			fmt.Sprintf("copying a whole %s takes %d separate reads or writes; at most %d are supported", types.TypeString(goType, t.x.qualifier), n, maxCopyLeaves), pos)
		return false
	}
	return true
}

func (x *extractor) qualifier(p *types.Package) string {
	if p == x.pkg.Types {
		return ""
	}
	return p.Name()
}

// load reads the value at a into register dst. Go copies structs and arrays
// piecewise, so reading one from shared state is one load per scalar.
func (t *fnTranslator) load(dst string, a *address, goType types.Type, ins ssa.Instruction) {
	ty, _ := t.x.mapType(goType)
	if !t.copyable(goType, ty, ins.Pos()) {
		return
	}
	path, ok := t.irPath(a, ins)
	if !ok {
		return
	}
	if a.local != "" {
		kv := []any{"dst", dst, "local", a.local}
		if len(path) > 0 {
			kv = append(kv, "path", path)
		}
		t.emit("load_local", ins.Pos(), kv...)
		return
	}
	if !isAggregate(ty) {
		if place, ok := t.leafPlace(a, path, nil, ins); ok {
			t.emit("load", ins.Pos(), "dst", dst, "place", place)
		}
		return
	}
	n := 0
	value := t.gather(ty, func(leafTy ir.Obj, leaf []ir.Obj) ir.Obj {
		reg := fmt.Sprintf("%s_%d", dst, n)
		n++
		t.addRegister(reg, leafTy)
		if place, ok := t.leafPlace(a, path, leaf, ins); ok {
			t.emit("load", ins.Pos(), "dst", reg, "place", place)
		}
		return ir.Reg(reg)
	}, nil)
	t.emit("let", ins.Pos(), "dst", dst, "value", value)
}

// leafPlace is the place of a leaf below address a. For the receiver itself
// the first projection names one of its fields.
func (t *fnTranslator) leafPlace(a *address, path, leaf []ir.Obj, ins ssa.Instruction) (ir.Obj, bool) {
	full := append(append([]ir.Obj{}, path...), leaf...)
	switch {
	case a.root:
		return ir.PathPlace(leaf[0]["name"].(string), leaf[1:]), true
	case a.slice != nil && a.index == nil: // the whole array
		return ir.ElemPlace(a.slice, full[0]["index"].(ir.Obj), full[1:]), true
	case a.slice != nil:
		idx, ok := a.owner.operand(a.index, ins)
		return ir.ElemPlace(a.slice, idx, full), ok
	}
	return ir.PathPlace(a.field, full), true
}

// gather builds a value of type ty from its leaves.
func (t *fnTranslator) gather(ty ir.Obj, leaf func(ty ir.Obj, path []ir.Obj) ir.Obj, path []ir.Obj) ir.Obj {
	at := func(s ir.Obj) []ir.Obj { return append(append([]ir.Obj{}, path...), s) }
	switch ty["kind"] {
	case "array":
		elems := []ir.Obj{}
		for i := int64(0); i < ty["len"].(int64); i++ {
			elems = append(elems, t.gather(ty["elem"].(ir.Obj), leaf, at(constIndex(i))))
		}
		return ir.ArrayLit(elems)
	case "struct":
		vals := []ir.Obj{}
		for _, f := range ty["fields"].([]ir.StructField) {
			vals = append(vals, t.gather(f.Ty, leaf, at(ir.FieldStep(f.Name))))
		}
		return ir.StructLit(ty, vals)
	}
	return leaf(ty, path)
}

func constIndex(i int64) ir.Obj {
	return ir.IndexStep(ir.Const(ir.IntValue(strconv.FormatInt(i, 10)), ir.IntType(64, true, "")))
}

// store writes a value to a, one store per scalar when a is shared.
func (t *fnTranslator) store(a *address, v ssa.Value, ins ssa.Instruction) {
	ty, reason := t.x.mapType(v.Type())
	if reason != "" {
		t.operand(v, ins) // reports the type
		return
	}
	if !t.copyable(v.Type(), ty, ins.Pos()) {
		return
	}
	val, ok := t.operand(v, ins)
	if !ok {
		return
	}
	path, ok := t.irPath(a, ins)
	if !ok {
		return
	}
	if a.local != "" {
		kv := []any{"local", a.local, "value", val}
		if len(path) > 0 {
			kv = append(kv, "path", path)
		}
		t.emit("store_local", ins.Pos(), kv...)
		return
	}
	if !isAggregate(ty) {
		if place, ok := t.leafPlace(a, path, nil, ins); ok {
			t.emit("store", ins.Pos(), "place", place, "value", val)
		}
		return
	}
	t.gather(ty, func(leafTy ir.Obj, leaf []ir.Obj) ir.Obj {
		if place, ok := t.leafPlace(a, path, leaf, ins); ok {
			t.emit("store", ins.Pos(), "place", place, "value", part(val, leafTy, leaf))
		}
		return nil
	}, nil)
}
