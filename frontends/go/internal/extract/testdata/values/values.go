// Package values exercises strings, structs and wrapped errors.
package values

import (
	"errors"
	"fmt"
	"sync"
)

var ErrFull = errors.New("full")

type Limits struct {
	Max  int
	Name string
}

type Good struct {
	mu     sync.Mutex
	Limits Limits
	State  string
	Rows   [2]Limits
	Last   error
}

func (g *Good) Copy() Limits       { return g.Limits }
func (g *Good) Set(l Limits)       { g.Limits = l }
func (g *Good) Row(i int) string   { return g.Rows[i].Name }
func (g *Good) Is(s string) bool   { return g.State == s }
func (g *Good) Same() bool         { return g.Rows[0] == g.Limits }
func (g *Good) Wrap(n int) error   { return fmt.Errorf("n=%d: %w", n, ErrFull) }
func (g *Good) Full(n int) bool    { return errors.Is(g.Wrap(n), ErrFull) }
func (g *Good) Keep()              { g.Last = ErrFull }
func (l Limits) allows(n int) bool { return n <= l.Max }
func (g *Good) Allows(n int) bool  { return g.Limits.allows(n) }
func (g *Good) Local(n int) int    { l := Limits{Max: n}; p := &l; p.Max++; return l.Max }

type Value struct{ N int }

func (v Value) Get() int { return v.N }

func (g *Good) Blank(_, p0, _ int) int { return p0 }

type Inner struct{ N int }

func (i *Inner) Inc()    { i.N++ }
func (i Inner) Get() int { return i.N }

type Outer struct{ Inner }

type named int

func (n named) String() string { return "x" }

type Partial struct {
	Ch chan int
	N  int
}

type Bad struct {
	S    string
	P    Partial
	Big  [65]int
	E, F error
}

func (b *Bad) Concat()                { b.S = b.S + "x" }
func (b *Bad) Len() int               { return len(b.S) }
func (b *Bad) Less() bool             { return b.S < "a" }
func (b *Bad) At() byte               { return b.S[0] }
func (b *Bad) InvalidText()           { b.S = "\xff" }
func (b *Bad) CopyPartial() Partial   { return b.P }
func (b *Bad) CopyBig() [65]int       { return b.Big }
func (b *Bad) SameError() bool        { return b.E == b.F }
func (b *Bad) IsOther() bool          { return errors.Is(b.E, b.F) }
func (b *Bad) TwoWraps() error        { return fmt.Errorf("%w %w", b.E, b.F) }
func (b *Bad) UserString() error      { return fmt.Errorf("%v", named(1)) }
func (b *Bad) Dynamic(f string) error { return fmt.Errorf(f) }
func (b *Bad) PartialField() int      { return b.P.N }
