// Package limits is called from the calls package.
package limits

import "errors"

var ErrTooMany = errors.New("too many")

func Check(n int) error {
	if n > 2 {
		return ErrTooMany
	}
	return nil
}

func Max[T int | int8](a, b T) T {
	if a > b {
		return a
	}
	return b
}
