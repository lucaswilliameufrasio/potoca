// Package maps exercises maps: supported uses on Good, one unsupported use
// per method on Bad.
package maps

import "sync"

type Item struct {
	A int
	B string
}

type Good struct {
	Items map[string]Item
	Seen  map[int]struct{}
}

func (g *Good) Get(k string) Item          { return g.Items[k] }
func (g *Good) Find(k string) (Item, bool) { i, ok := g.Items[k]; return i, ok }
func (g *Good) Has(k int) bool             { _, ok := g.Seen[k]; return ok }
func (g *Good) Put(k string, i Item)       { g.Items[k] = i }
func (g *Good) Drop(k string)              { delete(g.Items, k) }
func (g *Good) Init()                      { g.Items = make(map[string]Item) }
func (g *Good) Len() int                   { return len(g.Items) }
func (g *Good) IsNil() bool                { return g.Items == nil }
func (g *Good) All() map[string]Item       { return g.Items }
func (g *Good) Sum() (n int) {
	for _, i := range g.Items {
		n += i.A
	}
	return n
}
func (g *Good) First() string {
	for k := range g.Items {
		return k
	}
	return ""
}

type Partial struct {
	N  int
	Ch chan int
}

type Bad struct {
	mu    sync.Mutex
	Lists map[string][]int
	Ptrs  map[string]*Item
	Pairs map[Item]int
	Errs  map[string]error
	Part  map[string]Partial
	Ints  map[int]int
	S     string
}

func (b *Bad) Slices() int      { return len(b.Lists) }
func (b *Bad) Pointers() int    { return len(b.Ptrs) }
func (b *Bad) StructKeys() int  { return len(b.Pairs) }
func (b *Bad) Errors() error    { return b.Errs["a"] }
func (b *Bad) CopyPartial() int { return b.Part["a"].N }
func (b *Bad) Clear()           { clear(b.Ints) }
func (b *Bad) Param(m map[int]int) {
	b.Ints = m
}
func (b *Bad) RangeString() (n int) {
	for range b.S {
		n++
	}
	return n
}
func (b *Bad) Unlocks() {
	b.mu.Lock()
	for k := range b.Ints {
		b.mu.Unlock()
		b.mu.Lock()
		b.Ints[k] = 0
	}
	b.mu.Unlock()
}
