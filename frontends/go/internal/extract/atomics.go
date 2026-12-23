package extract

import (
	"fmt"
	"go/token"
	"go/types"
	"strings"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// atomicElem returns the type a sync/atomic type like atomic.Int64 holds, or
// nil for other types.
func atomicElem(t types.Type) types.Type {
	n, ok := types.Unalias(t).(*types.Named)
	if !ok || n.Obj().Pkg() == nil || n.Obj().Pkg().Path() != "sync/atomic" {
		return nil
	}
	kinds := map[string]types.BasicKind{
		"Bool": types.Bool, "Int32": types.Int32, "Int64": types.Int64,
		"Uint32": types.Uint32, "Uint64": types.Uint64, "Uintptr": types.Uintptr,
	}
	if k, ok := kinds[n.Obj().Name()]; ok {
		return types.Typ[k]
	}
	return nil
}

// atomicCall translates calls into sync/atomic: methods of its types and
// functions like atomic.AddInt64. Each is one indivisible operation.
func (t *fnTranslator) atomicCall(callee *ssa.Function, cc *ssa.CallCommon, pos token.Pos, dsts [][]string) bool {
	if callee.Pkg == nil || callee.Pkg.Pkg.Path() != "sync/atomic" || len(cc.Args) == 0 {
		return false
	}
	op := ""
	for _, name := range []string{"CompareAndSwap", "Add", "Load", "Store", "Swap"} {
		if rest, ok := strings.CutPrefix(callee.Name(), name); ok && (rest == "") == (callee.Signature.Recv() != nil) {
			op = name
		}
	}
	fail := func(why string) bool {
		t.unsupported("go.unsupported.atomic", fmt.Sprintf("%s: %s", callee, why), pos)
		return true
	}
	ptr, isPtr := cc.Args[0].Type().Underlying().(*types.Pointer)
	if op == "" || !isPtr {
		return fail("this operation is not supported (only Load, Store, Add, Swap and CompareAndSwap)")
	}
	elem := ptr.Elem()
	if e := atomicElem(elem); e != nil {
		elem = e
	}
	ty, reason := t.x.mapType(elem)
	if reason != "" {
		return fail(reason)
	}
	a := t.resolve(cc.Args[0])
	at, isInstr := cc.Args[0].(ssa.Instruction)
	switch {
	case a != nil && a.bad != "":
		return fail(a.bad)
	case a == nil || a.field == "":
		return fail("only fields of the receiver are supported")
	}
	if !isInstr { // a pointer parameter bound to a field
		at = t.fn.Blocks[0].Instrs[0]
	}
	path, ok := t.irPath(a, at)
	if !ok {
		return true
	}
	args := make([]ir.Obj, 0, 2)
	for _, v := range cc.Args[1:] {
		e, ok := t.expr(v)
		if !ok {
			return fail(fmt.Sprintf("argument %s is not modelled", v.Name()))
		}
		args = append(args, e)
	}
	var res []string
	if len(dsts) > 0 {
		res = dsts[0]
	}
	kv := []any{"place", ir.PathPlace(a.field, path)}
	switch op {
	case "Load", "Swap":
		old, more := t.first(res, ty)
		kv = append(kv, "old", old)
		if op == "Swap" {
			kv = append(kv, "value", args[0])
		}
		t.emit("atomic", pos, kv...)
		t.copies(old, more, pos)
	case "Store":
		t.emit("atomic", pos, append(kv, "old", t.temp(ty), "value", args[0])...)
	case "Add":
		old := t.temp(ty)
		sum := ir.Binary("add", ty, ir.Reg(old), args[0])
		t.emit("atomic", pos, append(kv, "old", old, "value", sum)...)
		for _, r := range res {
			t.emit("let", pos, "dst", r, "value", sum)
		}
	case "CompareAndSwap":
		swapped, more := t.first(res, ir.BoolType())
		t.emit("atomic", pos, append(kv, "old", t.temp(ty), "expect", args[0], "value", args[1], "swapped", swapped)...)
		t.copies(swapped, more, pos)
	}
	return true
}
