// Package inventory is correct/inventory without its mutex: every method is
// correct when calls do not overlap, but concurrent buyers race.
package inventory

import (
	"errors"
)

var (
	ErrInvalidQuantity = errors.New("quantity must be positive")
	ErrSoldOut         = errors.New("not enough tickets available")
	ErrNoReservation   = errors.New("not enough reserved tickets")
	ErrNothingSold     = errors.New("not enough sold tickets to refund")
)

// Inventory is NOT safe for concurrent use.
type Inventory struct {
	Capacity  int
	Available int
	Reserved  int
	Sold      int
	Refunded  int
}

// Reserve holds qty tickets for a buyer while they pay.
func (inv *Inventory) Reserve(qty int) error {
	if qty <= 0 {
		return ErrInvalidQuantity
	}
	if inv.Available < qty {
		return ErrSoldOut
	}
	inv.Available -= qty
	inv.Reserved += qty
	return nil
}

// Confirm turns reserved tickets into sold tickets after payment.
func (inv *Inventory) Confirm(qty int) error {
	if qty <= 0 {
		return ErrInvalidQuantity
	}
	if inv.Reserved < qty {
		return ErrNoReservation
	}
	inv.Reserved -= qty
	inv.Sold += qty
	return nil
}

// Expire releases a hold that was not paid in time.
func (inv *Inventory) Expire(qty int) error {
	if qty <= 0 {
		return ErrInvalidQuantity
	}
	if inv.Reserved < qty {
		return ErrNoReservation
	}
	inv.Reserved -= qty
	inv.Available += qty
	return nil
}

// Refund cancels sold tickets. Refunded tickets are not put back on sale.
func (inv *Inventory) Refund(qty int) error {
	if qty <= 0 {
		return ErrInvalidQuantity
	}
	if inv.Sold < qty {
		return ErrNothingSold
	}
	inv.Sold -= qty
	inv.Refunded += qty
	return nil
}
