// Package stock seeds two defects that are visible only through calls.
package stock

import (
	"errors"
	"sync"
)

var ErrSoldOut = errors.New("sold out")

type Stock struct {
	mu        sync.Mutex
	Available int
	Held      int
}

// Reserve checks and takes in two separate critical sections. Each helper is
// correctly locked, so there is no data race, but another caller can take the
// tickets between the two calls.
func (s *Stock) Reserve(qty int) error {
	if s.free() < qty {
		return ErrSoldOut
	}
	s.take(qty)
	return nil
}

func (s *Stock) free() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.Available
}

func (s *Stock) take(qty int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.Available -= qty
	s.Held += qty
}

// Release gives held tickets back. The deferred calls run in the wrong
// order: the last one registered runs first, so clear runs before restore.
func (s *Stock) Release() {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.Held > 0 {
		defer s.restore()
		defer s.clear()
	}
}

func (s *Stock) restore() { s.Available += s.Held }
func (s *Stock) clear()   { s.Held = 0 }
