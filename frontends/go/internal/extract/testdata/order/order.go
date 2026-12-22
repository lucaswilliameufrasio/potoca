// Package order exercises Go's evaluation order. In every method of Bad the
// language leaves the order of a read and a call open and the call changes
// what is read. In every method of Good the order is fixed or irrelevant.
package order

import (
	"sync"
	"sync/atomic"
)

type Pair struct{ X, Y int }

type Bad struct {
	N   int
	Arr [3]int
	S   []int
	M   map[string]int
	P   Pair
	A   int32
}

func (b *Bad) inc() int       { b.N++; return b.N }
func (b *Bad) deep() int      { return b.inc() }
func (b *Bad) ok() bool       { b.N++; return true }
func (b *Bad) setArr() int    { b.Arr[0] = 9; return 1 }
func (b *Bad) setX() int      { b.P.X = 9; return 1 }
func (b *Bad) grow() int      { b.S = append(b.S, 1); return 0 }
func (b *Bad) fill() int      { b.S[0] = 7; return 0 }
func (b *Bad) put() int       { b.M["a"] = 7; return 0 }
func (p Pair) sum() int       { return p.X + p.Y }
func (p *Pair) move() int     { p.X++; return p.X }
func bump(p *int) int         { *p += 2; return *p }
func pair(a, b int) int       { return a*100 + b }
func gen[T any](v T, p *T) T  { *p = v; return v }
func (b Bad) total(n int) int { return b.N + n }

func (b *Bad) Add() int           { return b.N + b.inc() }
func (b *Bad) AddReversed() int   { return b.inc() + b.N }
func (b *Bad) Nested() int        { return b.N + b.deep() }
func (b *Bad) Assign()            { b.N = b.N*10 + b.inc() }
func (b *Bad) OpAssign()          { b.N += b.inc() }
func (b *Bad) Argument() int      { return pair(b.N, b.inc()) }
func (b *Bad) LaterArg() int      { return b.inc() + pair(b.N, 1) }
func (b *Bad) Compare() bool      { return b.N == b.inc() }
func (b *Bad) Literal() Pair      { return Pair{b.N, b.inc()} }
func (b *Bad) Return() (int, int) { return b.N, b.inc() }
func (b *Bad) Tuple() int         { x, y := b.N, b.inc(); return x + y }
func (b *Bad) Var() int           { var x, y = b.N, b.inc(); return x + y }
func (b *Bad) Index() int         { return b.Arr[b.N] + b.inc() }
func (b *Bad) IndexTarget()       { b.Arr[b.N] = b.inc() }
func (b *Bad) Element() int       { return b.Arr[0]*10 + b.setArr() }
func (b *Bad) FieldOf() int       { return b.P.X + b.setX() }
func (b *Bad) Whole() int         { return b.P.sum() + b.setX() + b.P.X }
func (b *Bad) SliceTarget()       { b.S[0] = b.grow() }
func (b *Bad) SliceHeader() int   { return len(b.S) + b.grow() }
func (b *Bad) SliceElement() int  { return b.S[0] + b.fill() }
func (b *Bad) MapElement() int    { return b.M["a"] + b.put() }
func (b *Bad) MapLen() int        { return len(b.M) + b.put() }
func (b *Bad) Not() bool          { return b.ok() == (b.N > 1 && b.N < 5) }
func (b *Bad) Alias() int         { p := &b.P; return p.X + b.setX() }
func (b *Bad) PtrMethod() int     { return b.P.X + b.P.move() }
func (b *Bad) CopyRecv() int      { return b.total(b.inc()) }
func (b *Bad) Atomic() int32      { return b.A + atomic.AddInt32(&b.A, 1) }
func (b *Bad) Local() int         { x := 1; return x*10 + bump(&x) }
func (b *Bad) Param(x int) int    { return x*10 + bump(&x) }
func (b *Bad) Generic() int       { x := 1; return x + gen(5, &x) }
func (b *Bad) Closure() int {
	x := 1
	f := func() int { x++; return x }
	return x*10 + f()
}
func (b *Bad) Inline() int {
	x := 1
	return x + func() int { x++; return x }()
}
func (b *Bad) InClosure() int {
	x := 1
	return func() int { return x + bump(&x) }()
}
func (b *Bad) Cond() int {
	if b.N < b.inc() {
		return 1
	}
	return 0
}
func (b *Bad) Switch() int {
	switch b.N + b.inc() {
	case 1:
		return 1
	}
	return 0
}
func (b *Bad) Deferred() { defer pair(b.N, b.inc()) }
func (b *Bad) Named() (r int) {
	f := func() int { r = 7; return 1 }
	r = 1
	return r + f()
}

type Good struct {
	N, K int
	Arr  [3]int
	S    []int
	T    []bool
	M    map[string]int
	P    Pair
}

func (g *Good) inc() int     { g.N++; return g.N }
func (g *Good) get() int     { return g.N }
func (g *Good) setX() int    { g.P.X = 9; return 1 }
func (g *Good) view() []int  { return g.S }
func (g *Good) marks() int   { g.T[0] = true; return 0 }
func (g *Good) fresh() []int { s := []int{1, 2}; s[0] = 5; return s }
func (g *Good) local() int   { x := 1; return bump(&x) }

func (g *Good) Other() int       { return g.K + g.inc() }
func (g *Good) ReadOnly() int    { return g.N + g.get() }
func (g *Good) Calls() int       { return g.get() + g.inc() }
func (g *Good) Operand() int     { return pair(g.N, 2) + g.inc() }
func (g *Good) Chain() int       { return pair(g.N, pair(1, 2)) }
func (g *Good) And() bool        { return g.N > 0 && g.inc() > 0 }
func (g *Good) Or() bool         { return g.inc() > 9 || g.N == 0 }
func (g *Good) Logical() bool    { return (g.N > 0 || g.K > 0) == (g.inc() > 1) }
func (g *Good) Statements() int  { n := g.N; return n + g.inc() }
func (g *Good) Store()           { g.N = g.inc() }
func (g *Good) OtherField() int  { return g.P.Y + g.setX() }
func (g *Good) ViewElement() int { return g.view()[0] }
func (g *Good) OtherSlice() int  { return g.S[0] + g.marks() }
func (g *Good) Fresh() int       { return g.S[0] + g.fresh()[0] }
func (g *Good) FreshLocal() int  { x := 3; return x + g.local() }
func (g *Good) IndexCall() int   { return g.S[g.inc()%2] }
func (g *Good) Append()          { g.S = append(g.S, g.N) }
func (g *Good) Constant() int    { return len(g.Arr) + g.inc() }
func (g *Good) Param(x int) int  { return x + g.inc() }
func (g *Good) Closure() int {
	x := 1
	f := func() int { return x + g.K }
	return x + f()
}
func (g *Good) Switch() int {
	switch g.N {
	case g.inc():
		return 1
	case g.N:
		return 2
	}
	return 0
}
func (g *Good) Range() int {
	n := 0
	for _, v := range g.Arr {
		n += v
		g.inc()
	}
	return n
}
func (g *Good) Defer() int { defer g.inc(); return g.N }

// Shared is about several callers: no call changes what is read, but another
// caller can when the call synchronises.
type Shared struct {
	mu, other sync.Mutex
	wg        sync.WaitGroup
	N, K      int
	Fixed     int
	S         []int
}

func (s *Shared) Write(v int) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.N = v
	s.S[0] = v
}
func (s *Shared) lockedK() int { s.other.Lock(); defer s.other.Unlock(); return s.K }
func (s *Shared) lockedN() int { s.mu.Lock(); defer s.mu.Unlock(); return s.N }
func (s *Shared) release() int { s.mu.Unlock(); return 1 }
func (s *Shared) wait() int    { s.wg.Wait(); return 1 }
func (s *Shared) plain() int   { return s.K }

// The call takes or gives up the lock that protects the read.
func (s *Shared) Around() int  { return s.N + s.lockedN() }
func (s *Shared) Release() int { s.mu.Lock(); return s.N + s.release() }
func (s *Shared) Wait() int    { return s.wait() + s.N }
func (s *Shared) Elem() int    { return s.S[0] + s.lockedN() }

// The read is protected throughout, or nothing writes the field.
func (s *Shared) Held() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.N + s.lockedK()
}
func (s *Shared) HeldPlain() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.N + s.plain()
}
func (s *Shared) Unwritten() int { return s.Fixed + s.lockedN() }

// ReadLocked is about reader locks: they keep writers out, but a write under
// one excludes nobody who reads.
type ReadLocked struct {
	rw    sync.RWMutex
	other sync.Mutex
	N, W  int
}

func (r *ReadLocked) sync() int { r.other.Lock(); defer r.other.Unlock(); return 1 }
func (r *ReadLocked) Set()      { r.rw.Lock(); r.N = 1; r.rw.Unlock() }
func (r *ReadLocked) BadSet()   { r.rw.RLock(); r.W = 1; r.rw.RUnlock() }
func (r *ReadLocked) Safe() int {
	r.rw.RLock()
	defer r.rw.RUnlock()
	return r.N + r.sync()
}
func (r *ReadLocked) Unsafe() int {
	r.rw.RLock()
	defer r.rw.RUnlock()
	return r.W + r.sync()
}
func (r *ReadLocked) Maybe(b bool) int {
	if b {
		r.rw.RLock()
	}
	return r.N + r.sync()
}
