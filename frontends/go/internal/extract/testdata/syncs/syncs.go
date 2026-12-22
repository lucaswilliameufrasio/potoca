// Package syncs exercises sync.RWMutex and sync/atomic: supported uses on
// Good, one unsupported use per method on Bad.
package syncs

import (
	"sync"
	"sync/atomic"
)

type Good struct {
	mu sync.RWMutex
	N  atomic.Int64
	P  int32
	V  int
}

func (g *Good) Read() int {
	g.mu.RLock()
	defer g.mu.RUnlock()
	return g.V
}
func (g *Good) Write(v int) {
	g.mu.Lock()
	g.V = v
	g.mu.Unlock()
}
func (g *Good) Add() int64      { return g.N.Add(1) }
func (g *Good) Load() int64     { return g.N.Load() }
func (g *Good) Store()          { g.N.Store(1) }
func (g *Good) Swap() int64     { return g.N.Swap(1) }
func (g *Good) CAS() bool       { return g.N.CompareAndSwap(1, 2) }
func (g *Good) Function() int32 { return atomic.AddInt32(&g.P, 1) }

type Bad struct {
	mu   sync.RWMutex
	N    atomic.Int64
	U    atomic.Uint32
	Ptr  atomic.Pointer[int]
	Any  atomic.Value
	Wg   sync.WaitGroup
	List []int64
}

func (b *Bad) Try() bool     { return b.mu.TryRLock() }
func (b *Bad) Locker()       { b.mu.RLocker().Lock() }
func (b *Bad) Bits()         { b.U.Or(1) }
func (b *Bad) Pointer() *int { return b.Ptr.Load() }
func (b *Bad) Value()        { b.Any.Store(1) }
func (b *Bad) Element()      { atomic.AddInt64(&b.List[0], 1) }
func (b *Bad) Wait()         { b.Wg.Wait() }
func (b *Bad) Local() int64 {
	var n int64
	atomic.AddInt64(&n, 1)
	return n
}
