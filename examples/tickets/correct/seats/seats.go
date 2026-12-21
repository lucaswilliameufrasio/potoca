// Package seats issues tickets for numbered seats. Several buyers may try to
// buy the same seat at the same time; at most one active ticket may exist per
// seat and a ticket is admitted at the gate once.
package seats

import (
	"errors"
	"sync"
)

const NumSeats = 3

var (
	ErrNoSuchSeat = errors.New("no such seat")
	ErrTaken      = errors.New("seat already taken")
	ErrNoTicket   = errors.New("no active ticket for this seat")
	ErrUsed       = errors.New("ticket already used")
)

type Map struct {
	mu      sync.Mutex
	Holder  [NumSeats]int
	Tickets [NumSeats]int
	Used    [NumSeats]int
}

// Issue sells seat to buyer (buyer ids are positive).
func (m *Map) Issue(seat int, buyer int) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if seat < 0 || seat >= NumSeats {
		return ErrNoSuchSeat
	}
	if m.Holder[seat] != 0 {
		return ErrTaken
	}
	m.Holder[seat] = buyer
	m.Tickets[seat]++
	return nil
}

// Use admits the holder of seat once.
func (m *Map) Use(seat int) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if seat < 0 || seat >= NumSeats {
		return ErrNoSuchSeat
	}
	if m.Tickets[seat] == 0 {
		return ErrNoTicket
	}
	if m.Used[seat] != 0 {
		return ErrUsed
	}
	m.Used[seat] = 1
	return nil
}
