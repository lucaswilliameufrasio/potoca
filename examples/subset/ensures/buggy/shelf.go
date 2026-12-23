// Package buggy is ../correct with seeded defects, each marked BUG. The state
// between calls is right in all of them: only postconditions can tell.
package buggy

import (
	"errors"
	"sync"
)

const (
	NumBins = 2
	Room    = 2
)

var (
	ErrFull  = errors.New("bin is full")
	ErrNoBin = errors.New("no such bin")
)

type Shelf struct {
	mu    sync.Mutex
	Bins  [NumBins]int
	Total int
	limit int
}

// Put adds n items to a bin and returns how many the bin has then.
func (s *Shelf) Put(bin, n int) (int, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if bin < 0 || bin >= NumBins {
		return 0, ErrFull // BUG: the wrong error
	}
	if s.Bins[bin]+n > Room {
		return s.Bins[bin] + n, ErrFull // BUG: nothing was added
	}
	s.Bins[bin] += n
	s.Total += n
	return s.Bins[bin], nil
}

// Take removes everything from a bin that exists.
func (s *Shelf) Take(bin int) int {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.Total -= s.Bins[bin]
	s.Bins[bin] = 0
	return s.Bins[bin] // BUG: read after it was emptied
}

// Free returns the room left in all bins.
func (s *Shelf) Free() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.Bins[0] == Room {
		return 0 // BUG: the other bins may have room
	}
	return NumBins*Room - s.Total
}

// SetLimit returns the previous limit.
func (s *Shelf) SetLimit(limit int) (old int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if limit < 0 {
		return -1 // BUG: neither sets the limit nor returns the previous one
	}
	old, s.limit = s.limit, limit
	return old
}
