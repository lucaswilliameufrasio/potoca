// Package stock is a ticket stock split into small helpers: the methods under
// contract call other methods, functions, another package and closures.
package stock

import (
	"errors"
	"sync"

	"github.com/lucaswilliameufrasio/potoca/examples/subset/limits"
)

var ErrSoldOut = errors.New("sold out")

type Stock struct {
	mu        sync.Mutex
	Available int
	Held      int
	Sold      int
	// Calls counts finished operations, including failed ones.
	Calls int8
	// LastOK is false when the last operation failed.
	LastOK bool
}

// Reserve holds qty tickets.
func (s *Stock) Reserve(qty int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if qty == 0 {
		return nil // before any other defer is registered
	}
	defer s.finish()
	if err := limits.Check(qty); err != nil {
		s.LastOK = false
		return err
	}
	return s.take(qty)
}

// take moves tickets from available to held. The caller holds the lock.
func (s *Stock) take(qty int) (err error) {
	defer func() { s.LastOK = err == nil }()
	if s.Available < qty {
		return ErrSoldOut
	}
	move(&s.Available, &s.Held, qty)
	return nil
}

// Settle sells up to qty held tickets and releases the others.
func (s *Stock) Settle(qty int) (sold, released int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	sold, released = split(s.Held, qty)
	move(&s.Held, &s.Sold, sold)
	move(&s.Held, &s.Available, released)
	return sold, released
}

func (s *Stock) finish() {
	if s.Calls < 3 {
		s.Calls++
	}
}

// split divides n into a part of at most limit and the rest.
func split(n, limit int) (part, rest int) {
	part = limits.Min(n, limit)
	return part, n - part
}

// move transfers n units between two counters.
func move(from, to *int, n int) {
	*from -= n
	*to += n
}
