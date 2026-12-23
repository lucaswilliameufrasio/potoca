// Package limits holds rules shared by the examples. It shows that calls into
// other packages of the same module are verified too.
package limits

import "errors"

// MaxPerOrder is the largest quantity one order may hold.
const MaxPerOrder = 2

// ErrTooMany is returned for orders above MaxPerOrder.
var ErrTooMany = errors.New("too many tickets in one order")

// Check validates an order's quantity.
func Check(qty int) error {
	if qty < 0 {
		panic("negative quantity")
	}
	if qty > MaxPerOrder {
		return ErrTooMany
	}
	return nil
}

// Min returns the smaller value.
func Min[T int | int64](a, b T) T {
	if a < b {
		return a
	}
	return b
}
