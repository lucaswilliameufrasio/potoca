// Package odd holds valid code that is easy to get wrong.
package odd

import (
	"errors"
	"fmt"
	"sync"
	"sync/atomic"
)

type (
	Counter = atomic.Int64
	Mu      = sync.Mutex
	RW      = sync.RWMutex
	Group   = sync.WaitGroup
	Number  = int
)

type Aliases struct {
	N    Counter
	mu   Mu
	rw   RW
	wg   Group
	K    Number
	Flag bool
}

func (a *Aliases) Check() {
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.N.Load() == 0 {
		a.Flag = true
	}
}

func (a *Aliases) Read() int {
	a.rw.RLock()
	defer a.rw.RUnlock()
	return a.K
}

type (
	Node  struct{ Kids []Node }
	List  []List
	Table map[string]Table
	Left  struct{ R []Right }
	Right struct{ L map[int]Left }
	Holds struct {
		N    int
		Node Node
	}
)

type Trees struct {
	Huge  [1 << 20][1 << 10]int
	N     int
	Node  Node
	List  List
	Table Table
	Left  Left
	Holds Holds
}

func (t *Trees) Set()       { t.N = 1 }
func (t *Trees) Inside()    { t.Holds.N = 1 }
func (t *Trees) Touch()     { t.Node.Kids = nil }
func (t *Trees) Grow()      { t.List = append(t.List, nil) }
func (t *Trees) Lookup()    { t.Table["a"] = nil }
func (t *Trees) Copy()      { t.Holds = Holds{} }
func (t *Trees) Arg(n Node) { t.N = len(n.Kids) }

type Point struct{ X, Y int }

func fieldOf(p *Point)        { _ = &p.X }
func elemOf(p *[2]int, i int) { _ = &p[i] }

type Bounds struct {
	N     int
	Chans [2]chan int
	Lists [][]int
	P     *Point
}

func (b *Bounds) Array(i int)                 { _ = &b.Chans[i]; b.N = 1 }
func (b *Bounds) Slice(i int)                 { _ = &b.Lists[i]; b.N = 1 }
func (b *Bounds) NilField()                   { fieldOf(nil); b.N = 1 }
func (b *Bounds) NilElem(i int)               { elemOf(nil, i); b.N = 1 }
func (b *Bounds) Pointer()                    { _ = &b.P.X; b.N = 1 }
func (b *Bounds) MapParam(m map[string][]int) { m["a"] = nil; _ = m["b"]; delete(m, "c") }
func (b *Bounds) RangeParam(m map[string][]int) {
	for range m {
		b.N++
	}
}
func (b *Bounds) SliceParam(s [][]int) {
	s[0] = nil
	s = append(s[1:], s...)
	copy(s, s[:1])
	for _, x := range s {
		b.N += len(x)
	}
	clear(s)
}

var ErrBase = errors.New("base")

type Wraps struct{ N int }

func (w *Wraps) Trailing() error { return fmt.Errorf("%w x%", ErrBase) }
func (w *Wraps) Fine() error     { return fmt.Errorf("%w x%%", ErrBase) }
