// Package reservation is a deliberately defective copy of
// correct/reservation; see the comments marked BUG.
package reservation

import "errors"

type Status int

const (
	None Status = iota
	Held
	PaymentPending
	Confirmed
	Expired
	Used
	Refunded
)

// HoldMinutes is how long a hold lasts before it can expire.
const HoldMinutes = 10

var (
	ErrState       = errors.New("operation not allowed in the current state")
	ErrHoldExpired = errors.New("the hold has expired")
	ErrNotYet      = errors.New("the hold has not expired yet")
)

type Reservation struct {
	Status        Status
	HeldAt        int
	TicketsIssued int
	Uses          int
	Charges       int
	Refunds       int
}

// Hold creates the temporary reservation.
func (r *Reservation) Hold(now int) error {
	if r.Status != None {
		return ErrState
	}
	r.Status = Held
	r.HeldAt = now
	return nil
}

// StartPayment is accepted only while the hold is still valid.
func (r *Reservation) StartPayment(now int) error {
	if r.Status != Held {
		return ErrState
	}
	if now >= r.HeldAt+HoldMinutes {
		return ErrHoldExpired
	}
	r.Status = PaymentPending
	return nil
}

// Expire releases an unpaid hold. A hold whose payment already started is
// kept: the payment provider may still confirm it late.
func (r *Reservation) Expire(now int) error {
	if r.Status != Held {
		return ErrState
	}
	if now < r.HeldAt+HoldMinutes {
		return ErrNotYet
	}
	r.Status = Expired
	return nil
}

// ConfirmPayment handles the provider's confirmation webhook. Duplicated
// deliveries of the same confirmation are acknowledged without effect.
func (r *Reservation) ConfirmPayment(now int) error {
	// BUG: "be lenient with late webhooks": any reservation that is not
	// expired is confirmed, so a duplicated webhook charges twice.
	if r.Status == Expired || r.Status == None || r.Status == Held {
		return ErrState
	}
	r.Status = Confirmed
	r.Charges++
	r.TicketsIssued++
	return nil
}

// Use admits the ticket holder once.
func (r *Reservation) Use() error {
	// BUG: checks that a ticket exists instead of checking the status, so a
	// used ticket can be used again.
	if r.TicketsIssued == 0 {
		return ErrState
	}
	r.Status = Used
	r.Uses++
	return nil
}

// Refund returns the money for an unused ticket and cancels it.
func (r *Reservation) Refund() error {
	if r.Status != Confirmed {
		return ErrState
	}
	r.Status = Refunded
	r.Refunds++
	r.TicketsIssued--
	return nil
}
