// Package correct is a shelf of numbered bins. Its contract says what each
// call returns, not only what the shelf looks like between calls.
package correct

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
		return 0, ErrNoBin
	}
	if s.Bins[bin]+n > Room {
		return s.Bins[bin], ErrFull
	}
	s.Bins[bin] += n
	s.Total += n
	return s.Bins[bin], nil
}

// Take removes everything from a bin that exists.
func (s *Shelf) Take(bin int) int {
	s.mu.Lock()
	defer s.mu.Unlock()
	n := s.Bins[bin]
	s.Bins[bin] = 0
	s.Total -= n
	return n
}

// Free returns the room left in all bins.
func (s *Shelf) Free() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return NumBins*Room - s.Total
}

// SetLimit returns the previous limit.
func (s *Shelf) SetLimit(limit int) (old int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	old, s.limit = s.limit, limit
	return old
}
