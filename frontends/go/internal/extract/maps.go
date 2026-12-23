package extract

import (
	"fmt"
	"go/token"
	"go/types"

	"golang.org/x/tools/go/ssa"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// Maps follow ADR 0012: values are references into a heap, one operation
// reads or writes one entry, and the order of an iteration is left open.

// mapMapType maps map[key]elem.
func (x *extractor) mapMapType(t types.Type, m *types.Map) (ir.Obj, string) {
	key, reason := x.mapType(m.Key())
	if reason != "" {
		return nil, reason
	}
	switch key["kind"] {
	case "int", "bool", "string":
	default:
		return nil, fmt.Sprintf("type %s is not supported (map keys must be integers, bools or strings)", t)
	}
	elem, reason := x.mapType(m.Elem())
	switch {
	case reason != "":
		return nil, reason
	case elem["kind"] == "error":
		return nil, fmt.Sprintf("type %s is not supported (errors inside maps are not)", t)
	case hasRef(elem):
		return nil, fmt.Sprintf("type %s is not supported (slices and maps inside maps are not)", t)
	}
	return ir.MapType(key, elem), ""
}

// mapIter is a range loop over a map.
type mapIter struct {
	m, elem    ir.Obj
	key        ir.Obj
	todo, seen string
}

// iterNext is a place where an iteration continues, for checkIterations.
type iterNext struct {
	block *ir.Block
	t     *fnTranslator
	pos   token.Pos
}

// mapOperand is a map value and its type.
func (t *fnTranslator) mapOperand(v ssa.Value, ins ssa.Instruction) (m, ty ir.Obj, ok bool) {
	if m, ok = t.operand(v, ins); !ok {
		return nil, nil, false
	}
	ty, reason := t.x.mapType(v.Type())
	if reason != "" { // a parameter, for example
		t.unsupported("go.unsupported.map", fmt.Sprintf("%q: %s", ins.String(), reason), ins.Pos())
		return nil, nil, false
	}
	return m, ty, true
}

func (t *fnTranslator) makeMap(v *ssa.MakeMap) {
	dst, ok := t.regs[v]
	if !ok {
		_, reason := t.x.mapType(v.Type())
		t.unsupported("go.unsupported.map", "make: "+reason, v.Pos())
		return
	}
	t.emit("make_map", v.Pos(), "dst", dst)
}

func (t *fnTranslator) mapUpdate(v *ssa.MapUpdate) {
	m, ty, ok := t.mapOperand(v.Map, v)
	if !ok || !t.copyable(v.Value.Type(), ty["elem"].(ir.Obj), v.Pos()) {
		return
	}
	key, ok1 := t.operand(v.Key, v)
	val, ok2 := t.operand(v.Value, v)
	if !ok1 || !ok2 {
		return
	}
	t.emit("panic_if", v.Pos(), "cond", ir.Unary("is_nil", ir.BoolType(), m),
		"message", "assignment to entry in nil map")
	t.emit("map_set", v.Pos(), "map", m, "key", key, "value", val)
}

func (t *fnTranslator) lookup(v *ssa.Lookup) {
	mt, isMap := v.X.Type().Underlying().(*types.Map)
	if !isMap {
		t.unsupported("go.unsupported.string", fmt.Sprintf("%q: indexing a string is not supported (strings are opaque)", v.String()), v.Pos())
		return
	}
	m, ty, ok := t.mapOperand(v.X, v)
	if !ok {
		return
	}
	elem := ty["elem"].(ir.Obj)
	if !t.copyable(mt.Elem(), elem, v.Pos()) {
		return
	}
	key, ok := t.operand(v.Index, v)
	if !ok {
		return
	}
	dsts := [][]string{{t.regs[v]}, nil}
	if v.CommaOk {
		dsts = t.tupleRegs(v, 2)
	}
	dst, extra := t.first(dsts[0], elem)
	kv := []any{"dst", dst, "map", m, "key", key, "elem", elem}
	var moreOk []string
	if len(dsts[1]) > 0 {
		kv = append(kv, "ok", dsts[1][0])
		moreOk = dsts[1][1:]
	}
	t.emit("map_get", v.Pos(), kv...)
	t.copies(dst, extra, v.Pos())
	if len(moreOk) > 0 {
		t.copies(dsts[1][0], moreOk, v.Pos())
	}
}

// first picks the register an instruction writes; the others get copies.
func (t *fnTranslator) first(regs []string, ty ir.Obj) (string, []string) {
	if len(regs) == 0 {
		return t.temp(ty), nil
	}
	return regs[0], regs[1:]
}

func (t *fnTranslator) copies(from string, to []string, pos token.Pos) {
	for _, r := range to {
		t.emit("let", pos, "dst", r, "value", ir.Reg(from))
	}
}

// tupleRegs returns, per component of a tuple, the registers that receive it.
func (t *fnTranslator) tupleRegs(v ssa.Value, n int) [][]string {
	out := make([][]string, n)
	for _, ref := range *v.Referrers() {
		if e, ok := ref.(*ssa.Extract); ok {
			if r, ok := t.regs[e]; ok {
				out[e.Index] = append(out[e.Index], r)
			}
		}
	}
	return out
}

// iteration returns the state of a range loop; nil after a diagnostic.
func (t *fnTranslator) iteration(r *ssa.Range, ins ssa.Instruction) *mapIter {
	if it, ok := t.iters[r]; ok {
		return it
	}
	t.iters[r] = nil
	mt, isMap := r.X.Type().Underlying().(*types.Map)
	if !isMap {
		t.unsupported("go.unsupported.string", "ranging over a string is not supported (strings are opaque)", r.Pos())
		return nil
	}
	m, ty, ok := t.mapOperand(r.X, ins)
	if !ok || !t.copyable(mt.Elem(), ty["elem"].(ir.Obj), r.Pos()) {
		return nil
	}
	key := ty["key"].(ir.Obj)
	it := &mapIter{m: m, key: key, elem: ty["elem"].(ir.Obj)}
	it.todo, it.seen = t.temp(ir.KeysType(key)), t.temp(ir.KeysType(key))
	t.iters[r] = it
	return it
}

func (t *fnTranslator) mapRange(v *ssa.Range) {
	if it := t.iteration(v, v); it != nil {
		t.emit("map_range", v.Pos(), "map", it.m, "todo", it.todo, "seen", it.seen)
	}
}

func (t *fnTranslator) mapNext(v *ssa.Next) {
	r, ok := v.Iter.(*ssa.Range)
	if !ok {
		t.unsupported("go.unsupported.instruction", fmt.Sprintf("%q is not supported", v.String()), v.Pos())
		return
	}
	it := t.iteration(r, v)
	if it == nil {
		return
	}
	regs := t.tupleRegs(v, 3)
	okReg, moreOk := t.first(regs[0], ir.BoolType())
	key, moreKeys := t.first(regs[1], it.key)
	kv := []any{"map", it.m, "todo", it.todo, "seen", it.seen, "ok", okReg, "key", key}
	if len(regs[2]) > 0 {
		kv = append(kv, "value", regs[2][0])
	}
	pos := r.Pos()
	t.emit("map_next", pos, kv...)
	t.copies(okReg, moreOk, pos)
	t.copies(key, moreKeys, pos)
	if len(regs[2]) > 1 {
		t.copies(regs[2][0], regs[2][1:], pos)
	}
	t.b.iterations = append(t.b.iterations, iterNext{block: t.b.cur, t: t, pos: pos})
}

// checkIterations reports loops over a map that release a mutex. Another
// call could then delete a visited key and add it back, and Go may visit
// such a key again; the iteration only follows deletions of its own call.
func (b *procBuilder) checkIterations() {
	for _, it := range b.iterations {
		inLoop := b.reachable(it.block)
		if !inLoop[it.block.ID] {
			continue // the body always leaves the loop
		}
		for id := range inLoop {
			if !b.reachable(b.proc.Blocks[id])[it.block.ID] {
				continue
			}
			for _, ins := range b.proc.Blocks[id].Instrs {
				if ins["op"] == "unlock" || ins["op"] == "unlock_shared" {
					it.t.unsupported("go.unsupported.map", "a loop over a map that unlocks a mutex is not supported (other calls could change the map during the iteration)", it.pos)
					return
				}
			}
		}
	}
}

// reachable returns the blocks that can run after from.
func (b *procBuilder) reachable(from *ir.Block) map[int]bool {
	seen := map[int]bool{}
	work := []*ir.Block{from}
	for len(work) > 0 {
		cur := work[len(work)-1]
		work = work[:len(work)-1]
		for _, k := range []string{"target", "then_target", "else_target"} {
			if to, ok := cur.Term[k].(ir.Target); ok && !seen[to.Block] {
				seen[to.Block] = true
				work = append(work, b.proc.Blocks[to.Block])
			}
		}
	}
	return seen
}
