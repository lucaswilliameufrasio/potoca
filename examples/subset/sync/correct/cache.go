// Package correct is a value with a version, read by many goroutines, and a
// limiter that admits a fixed number of them without a lock.
package correct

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
	c.mu.Lock()
	defer c.mu.Unlock()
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
	for {
		n := c.Active.Load()
		if n >= Limit {
			return false
		}
		if c.Active.CompareAndSwap(n, n+1) {
			return true
		}
	}
}
