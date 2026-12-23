// Package buggy is ../correct with seeded defects, each marked BUG.
package buggy

import (
	"sync"
	"sync/atomic"
)

const Limit = 1

type Cache struct {
	mu      sync.RWMutex
	Value   int
	Version int
	Torn    atomic.Bool
	Active  atomic.Int32
}

func (c *Cache) Set(v int) {
	// BUG: a read lock does not keep readers out.
	c.mu.RLock()
	defer c.mu.RUnlock()
	c.Value = v
	c.Version = v
}

// Get checks that value and version belong together.
func (c *Cache) Get() int {
	c.mu.RLock()
	defer c.mu.RUnlock()
	if c.Value != c.Version {
		c.Torn.Store(true)
	}
	return c.Value
}

// Enter admits at most Limit callers.
func (c *Cache) Enter() bool {
	if c.Active.Load() >= Limit {
		return false
	}
	c.Active.Add(1) // BUG: another caller may have entered since the check
	return true
}

// Refresh reads through Get while it holds the read lock itself.
func (c *Cache) Refresh() int {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return c.Get() // BUG: deadlocks if a writer started waiting in between
}

func (c *Cache) Reset() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.Value, c.Version = 0, 0
}
