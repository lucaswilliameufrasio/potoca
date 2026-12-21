// Package inventory is a deliberately defective copy of correct/inventory.
// It contains two realistic bugs; see the comments marked BUG.
package inventory

import (
	"errors"
	"sync"
)

var (
	ErrInvalidQuantity = errors.New("quantity must be positive")
	ErrSoldOut         = errors.New("not enough tickets available")
	ErrNoReservation   = errors.New("not enough reserved tickets")
	ErrNothingSold     = errors.New("not enough sold tickets to refund")
)

type Inventory struct {
	mu        sync.Mutex
	Capacity  int
	Available int
	Reserved  int
	Sold      int
	Refunded  int
}

func (inv *Inventory) Reserve(qty int) error {
	inv.mu.Lock()
	defer inv.mu.Unlock()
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
	inv.mu.Lock()
	defer inv.mu.Unlock()
	if qty <= 0 {
		return ErrInvalidQuantity
	}
	if inv.Reserved >= qty {
		inv.Reserved -= qty
	} else {
		// BUG: a late payment confirmation whose hold already expired is
		// still honoured by taking tickets straight from available stock,
		// without checking that any are left.
		inv.Available -= qty
	}
	inv.Sold += qty
	return nil
}

func (inv *Inventory) Expire(qty int) error {
	inv.mu.Lock()
	defer inv.mu.Unlock()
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

func (inv *Inventory) Refund(qty int) error {
	inv.mu.Lock()
	defer inv.mu.Unlock()
	if qty <= 0 {
		return ErrInvalidQuantity
	}
	if inv.Sold < qty {
		return ErrNothingSold
	}
	inv.Sold -= qty
	inv.Refunded += qty
	// BUG: refunded tickets are put back on sale, creating stock.
	inv.Available += qty
	return nil
}
