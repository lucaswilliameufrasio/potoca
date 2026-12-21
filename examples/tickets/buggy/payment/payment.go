// Package payment is a deliberately defective copy of correct/payment; see the
// comments marked BUG.
package payment

import "errors"

type State int

const (
	Pending State = iota
	Authorized
	Captured
	Refunded
)

type Event int

const (
	EvAuthorized Event = iota + 1
	EvCaptured
	EvRefunded
)

var ErrUnknownEvent = errors.New("unknown event kind")

type Payment struct {
	State    State
	LastSeq  int
	Captures int
	Refunds  int
	// Balance is the money currently held: +1 per capture, -1 per refund.
	Balance int
}

// Handle applies the event numbered seq. It returns nil for duplicates and
// stale events so the provider stops retrying them.
func (p *Payment) Handle(seq int, kind Event) error {
	if kind < EvAuthorized || kind > EvRefunded {
		return ErrUnknownEvent
	}
	// BUG: only an immediate redelivery is detected; a retry that arrives
	// after a newer event is applied again.
	if seq == p.LastSeq {
		return nil
	}
	p.LastSeq = seq
	switch kind {
	case EvAuthorized:
		if p.State == Pending {
			p.State = Authorized
		}
	case EvCaptured:
		// BUG: a capture arriving after a refund re-captures the payment.
		if p.State != Captured {
			p.State = Captured
			p.Captures++
			p.Balance++
		}
	case EvRefunded:
		if p.State == Captured {
			p.State = Refunded
			p.Refunds++
			p.Balance--
		}
	}
	return nil
}
