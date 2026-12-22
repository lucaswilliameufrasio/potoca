// Package sample exercises the Go frontend: supported constructs on Counter,
// one unsupported construct per method on Odd.
package sample

import (
	"errors"
	"sync"
)

var ErrFull = errors.New("full")

const Limit = 3

type Counter struct {
	mu    sync.Mutex
	N     int
	Small uint8
	Flags [2]bool
}

func (c *Counter) Inc(by int) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.N+by > Limit {
		return ErrFull
	}
	for i := 0; i < by; i++ {
		c.N++
	}
	c.Small += uint8(by)
	c.Flags[by%2] = true
	return nil
}

func (c *Counter) Half() int {
	return c.N / 2
}

type Odd struct {
	M  map[int][]int
	Ch chan int
	N  int
}

func helper(x int) int { return x + 1 }

func (o *Odd) UsesMap()     { o.M[1] = nil }
func (o *Odd) UsesChannel() { o.Ch <- 1 }
func (o *Odd) CallsHelper() { o.N = helper(o.N) }
func (o *Odd) Bitwise()     { o.N = o.N & 1 }
func (o *Odd) StartsGoroutine() {
	go func() { o.N = 1 }()
}

func (o *Odd) CallsMethod() { o.UsesMap() }

func (o *Odd) Recovers() {
	defer func() { _ = recover() }()
	o.N = 1
}

func (o Odd) ValueReceiver() int { return o.N }

func (c *Counter) Switch(k int) int {
	switch k {
	case 0:
		return 1
	case 1, 2:
		return c.N
	default:
		return -1
	}
}
