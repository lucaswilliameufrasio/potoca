// Package semantics exercises the corners of Go's call semantics. Its contract
// has no interesting invariant: it exists for the differential test, which
// compares the extracted model with the compiled code.
package semantics

import "errors"

var errOdd = errors.New("odd")

type level int8

func (l level) high() bool { return l > 2 }

type Log struct {
	// Trace records the order of events as digits, most recent last.
	Trace int32
	Cells [3]int8
	Level level
}

func (l *Log) note(digit int32) { l.Trace = (l.Trace*10 + digit) % 100000 }

// Defers registers defers on some paths only, and runs them last in, first out.
func (l *Log) Defers(n int) int {
	l.Trace = 0
	defer l.note(1)
	if n > 0 {
		defer l.note(2)
	}
	if n == 2 {
		return l.after(3)
	}
	if n > 1 {
		defer l.note(4)
	}
	return l.after(5)
}

func (l *Log) after(d int32) int {
	defer l.note(d + 1)
	l.note(d)
	return int(l.Trace)
}

// Loop calls a helper whose defer is conditional, so a flag that survived one
// iteration would show up in the next.
func (l *Log) Loop(n int8) (sum int) {
	l.Trace = 0
	for i := int8(0); i < n; i++ {
		sum += l.step(i)
	}
	return sum
}

func (l *Log) step(i int8) int {
	if i%2 == 0 {
		defer l.note(7)
		if i == 2 {
			return 100
		}
	}
	l.note(int32(i))
	return int(i)
}

// Arguments of a deferred call are evaluated by the defer statement.
func (l *Log) DeferArgs(n int32) {
	l.Trace = n
	defer l.note(l.Trace % 10)
	l.Trace = 9
}

// NamedResult is changed by a deferred closure after the return statement.
func (l *Log) NamedResult(n int) (r int, err error) {
	defer func() {
		r *= 2
		if err != nil {
			r = -1
		}
	}()
	if n%2 == 1 {
		return n, errOdd
	}
	return n + 1, nil
}

// Swap returns several results through two calls and a loop.
func (l *Log) Swap(a, b, times int) (int, int) {
	for range times {
		a, b = swap(a, b)
	}
	return a, b
}

func swap(a, b int) (int, int) { return b, a }

// Bump takes the address of an array element; the index is checked first.
func (l *Log) Bump(i int) int8 {
	bump(&l.Cells[i])
	bump(&l.Cells[(i+1)%3])
	total := int8(0)
	for j := range 3 {
		add(&total, l.Cells[j])
	}
	return total
}

func bump(c *int8) {
	if *c < 3 {
		*c++
	}
}

func add(to *int8, n int8) { *to += n }

// Raise calls a method on a named integer.
func (l *Log) Raise() bool {
	if !l.Level.high() {
		l.Level++
	}
	return l.Level.high()
}

// Nested panics two calls deep, after the caller changed state.
func (l *Log) Nested(n int) int {
	l.Trace = 42
	return outer(n) + 1
}

func outer(n int) int { return inner(10, n) }

func inner(a, b int) int { return a / b }
