// Package slices exercises slices: supported uses on Good, one unsupported
// use per method on Bad.
package slices

type Item struct {
	A int
	B string
}

type Good struct {
	Ints  []int
	Items []Item
}

func (g *Good) Push(x int)      { g.Ints = append(g.Ints, x) }
func (g *Good) PushItem(i Item) { g.Items = append(g.Items, i) }
func (g *Good) First() Item     { return g.Items[0] }
func (g *Good) SetB(i int)      { g.Items[i].B = "x" }
func (g *Good) Cut(i, j int)    { g.Ints = g.Ints[i:j] }
func (g *Good) Empty() bool     { return g.Ints == nil || len(g.Ints) == 0 }
func (g *Good) All() []int      { return g.Ints }
func (g *Good) Join()           { g.Ints = append(g.Ints, g.Ints...) }
func (g *Good) Sum() (n int) {
	for _, x := range g.Ints {
		n += x
	}
	return n
}

type Partial struct {
	N  int
	Ch chan int
}

type Bad struct {
	Deep  [][]int
	Errs  []error
	Part  []Partial
	Bytes []byte
	Arr   [3]int
	Ints  []int
	S     string
}

func (b *Bad) Nested() int       { return len(b.Deep) }
func (b *Bad) Errors() error     { return b.Errs[0] }
func (b *Bad) Cap() int          { return cap(b.Ints) }
func (b *Bad) SliceField()       { b.Ints = b.Arr[:] }
func (b *Bad) FromString()       { b.Bytes = append(b.Bytes, b.S...) }
func (b *Bad) Convert()          { b.Bytes = []byte(b.S) }
func (b *Bad) CopyPartial()      { b.Part = append(b.Part, b.Part[0]) }
func (b *Bad) Param(xs []int)    { b.Ints = xs }
func (b *Bad) Clear()            { clear(b.Ints) }
func (b *Bad) Substring() string { return b.S[1:] }
func (b *Bad) PartialField() int { return b.Part[0].N }
