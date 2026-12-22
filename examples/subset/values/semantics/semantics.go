// Package semantics exercises the corners of strings, structs and errors for
// the differential test, which compares the model with the compiled code.
package semantics

import (
	"errors"
	"fmt"
)

var (
	ErrA = errors.New("a: 100%")
	ErrB = errors.New("b")
)

type kind string

type Point struct{ X, Y int8 }

type Shape struct {
	Name  string
	Kind  kind
	At    Point
	Trail [2]Point
	_     int
}

func (s Shape) moved(dx int8) Shape {
	s.At.X += dx // changes the copy
	s.Trail[0], s.Trail[1] = s.At, s.Trail[0]
	return s
}

// Grow and Tag are promoted to Board.
func (s *Shape) Grow() { s.At.Y++ }

func (s Shape) Tag() string { return s.Name }

type Board struct {
	Shape
	Other Shape
	Hits  int8
}

// Rename stores strings that need escaping.
func (b *Board) Rename(s string) bool {
	old := b.Name
	b.Name = s
	switch s {
	case "é\n\"\\u{e9}":
		b.Kind = "odd"
	case "":
		b.Kind = ""
	default:
		b.Kind = kind("plain")
	}
	return old == b.Name
}

// Move must not change the receiver through the copy.
func (b *Board) Move(dx int8) (Shape, bool) {
	m := b.Shape.moved(dx)
	return m, m == b.Shape
}

func (b *Board) Commit(dx int8) { b.Shape = b.moved(dx) }

func (b *Board) Swap() { b.Shape, b.Other = b.Other, b.Shape }

func (b *Board) Put(p Point, i int) {
	b.Trail[i] = p
	q := &b.Other.Trail[i]
	q.X, q.Y = p.Y, p.X
}

func (b *Board) Reset() { *b = Board{Hits: b.Hits} }

// ByValue counts on a copy.
func (b Board) ByValue() int8 {
	b.Hits++
	return b.Hits
}

// Failures makes, wraps, stores and inspects errors.
type Failures struct {
	Name string
	Err  error
	// Wrong is set when errors.Is finds a sentinel it should not, or misses
	// one it should find.
	Wrong bool
}

func (f *Failures) fail(n int) error {
	switch n {
	case 0:
		return nil
	case 1:
		return ErrA
	case 2:
		return fmt.Errorf("static %%: %w", ErrB)
	case 3:
		return fmt.Errorf("n=%d %s: %w", n, f.Name, f.fail2())
	}
	return fmt.Errorf("no chain: %v", ErrB)
}

func (f *Failures) fail2() error { return fmt.Errorf("inner: %w", ErrA) }

// Fail reports which sentinels are in the chain.
func (f *Failures) Fail(n int) (a, bb, isNil bool, err error) {
	err = f.fail(n)
	f.Err = err
	a, bb = errors.Is(err, ErrA), errors.Is(err, ErrB)
	if a != (n == 1 || n == 3) || bb != (n == 2) {
		f.Wrong = true
	}
	return a, bb, errors.Is(err, nil), err
}

// WrapNil wraps a nil error, which is still an error.
func (f *Failures) WrapNil() error {
	return fmt.Errorf("outer: %w", f.fail(0))
}

func (f *Failures) Last() bool { return f.Err == ErrA || errors.Is(f.Err, ErrB) }
