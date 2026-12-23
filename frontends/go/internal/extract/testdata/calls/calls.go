// Package calls exercises static calls: supported shapes on S, one
// unsupported shape per method on Bad.
package calls

import (
	"strconv"
	"sync"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/extract/testdata/calls/limits"
)

type S struct {
	mu sync.Mutex
	N  int
	A  [2]int
}

func (s *S) Nested(n int) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := limits.Check(n); err != nil {
		return err
	}
	s.outer(n)
	return nil
}

func (s *S) outer(n int) { s.inner(n) }

func (s *S) inner(n int) {
	s.N = limits.Max(s.N, n)
}

func (s *S) Pointers(i int) {
	set(&s.N, 1)
	set(&s.A[i], 2)
	lock(&s.mu)
	s.mu.Unlock()
	x := 0
	set(&x, 3)
	s.N = x
}

func set(p *int, v int) { *p = v }

func lock(mu *sync.Mutex) { mu.Lock() }

func (s *S) Locked() int {
	return s.get() + s.get()
}

func (s *S) get() int {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.N
}

func (s *S) Closure() (n int) {
	s.mu.Lock()
	defer func() {
		n = s.N
		s.mu.Unlock()
	}()
	s.N++
	return 0
}

func (s *S) Conditional(n int) {
	if n > 0 {
		defer s.inner(n)
	}
	s.N = 0
}

type doer interface{ do() }

type Bad struct {
	N int
	D doer
	F func()
	T [2]int
}

func (b *Bad) Direct(n int) int {
	if n == 0 {
		return 0
	}
	return b.Direct(n - 1)
}

func (b *Bad) Mutual(n int) { b.ping(n) }
func (b *Bad) ping(n int)   { b.pong(n) }
func (b *Bad) pong(n int)   { b.ping(n) }

func dyn(d doer) { d.do() }

func (b *Bad) Interface() { dyn(nil) }

func (b *Bad) FuncValue(n int) {
	f := one
	if n > 0 {
		f = two
	}
	b.N = f()
}

func one() int { return 1 }
func two() int { return 2 }

func (b *Bad) Stdlib(n int) { b.N = len(strconv.Itoa(n)) }

func (b *Bad) LoopDefer() {
	for i := 0; i < 2; i++ {
		defer b.ok()
	}
}

func (b *Bad) ok() { b.N++ }

func (b *Bad) StoredPointer() bool {
	p, q := &b.T[0], &b.T[1]
	return p == q
}

// Other changes a fresh value, not the receiver.
func (b *Bad) Other() { touch(new(Bad)) }

func touch(b *Bad) { b.N = 1 }

func (b *Bad) EscapingClosure() { run(func() { b.N = 1 }) }

func run(f func()) { f() }

func (b *Bad) Deep()   { b.level1() }
func (b *Bad) level1() { b.level2() }
func (b *Bad) level2() { b.N = b.N << 1 }
