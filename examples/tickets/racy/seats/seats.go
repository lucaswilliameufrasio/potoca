// Package seats is correct/seats without the mutex and without the bounds
// check in Use; see the comments marked BUG.
package seats

import "errors"

const NumSeats = 3

var (
	ErrNoSuchSeat = errors.New("no such seat")
	ErrTaken      = errors.New("seat already taken")
	ErrNoTicket   = errors.New("no active ticket for this seat")
	ErrUsed       = errors.New("ticket already used")
)

type Map struct {
	Holder  [NumSeats]int
	Tickets [NumSeats]int
	Used    [NumSeats]int
}

// Issue sells seat to buyer (buyer ids are positive).
// BUG: without a lock, two buyers can both see the seat free.
func (m *Map) Issue(seat int, buyer int) error {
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
	// BUG: no bounds check; an unknown seat number panics.
	if m.Tickets[seat] == 0 {
		return ErrNoTicket
	}
	if m.Used[seat] != 0 {
		return ErrUsed
	}
	m.Used[seat] = 1
	return nil
}
