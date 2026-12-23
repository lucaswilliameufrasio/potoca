// Package semantics exercises sync.RWMutex and sync/atomic for the
// differential test, which compares the extracted model with compiled code.
package semantics

import (
	"sync"
	"sync/atomic"
)

type Gauge struct {
	mu    sync.RWMutex
	Value int
	N     atomic.Int64
	Small atomic.Uint32
	On    atomic.Bool
	Plain int32
	Slots [2]int64
	Added int
	wg    sync.WaitGroup
}

func (g *Gauge) Read() int {
	g.mu.RLock()
	defer g.mu.RUnlock()
	return g.Value
}

func (g *Gauge) Write(v int) (old int) {
	g.mu.Lock()
	defer g.mu.Unlock()
	old, g.Value = g.Value, v
	return old
}

// TwoReaders holds the read lock twice, which works while no writer waits.
func (g *Gauge) TwoReaders() int {
	g.mu.RLock()
	g.mu.RLock()
	v := g.Value
	g.mu.RUnlock()
	g.mu.RUnlock()
	g.mu.Lock()
	g.mu.Unlock()
	return v
}

func (g *Gauge) Add(d int64) int64 { return g.N.Add(d) }

func (g *Gauge) SwapN(v int64) (int64, int64) { return g.N.Swap(v), g.N.Load() }

func (g *Gauge) Exchange(old, v int64) (bool, int64) {
	ok := g.N.CompareAndSwap(old, v)
	return ok, g.N.Load()
}

func (g *Gauge) Toggle(b bool) bool {
	g.On.Store(!b)
	return g.On.CompareAndSwap(true, b)
}

func (g *Gauge) Functions(i int, d int32) (int32, int64) {
	g.Small.Store(uint32(i))
	atomic.StoreInt64(&g.Slots[i], int64(d))
	atomic.AddInt64(&g.Slots[i], 2)
	n := atomic.AddInt32(&g.Plain, d)
	bump(&g.Plain)
	atomic.CompareAndSwapInt32(&g.Plain, 3, 0)
	return n, atomic.SwapInt64(&g.Slots[i], 7)
}

func bump(p *int32) { atomic.AddInt32(p, 1) }

func (g *Gauge) Group(n int) {
	g.wg.Add(n) // panics if the counter gets negative
	g.Added += n
	if g.Added > 0 {
		g.wg.Done()
		g.Added--
	}
	if g.Added == 0 {
		g.wg.Wait()
	}
}
