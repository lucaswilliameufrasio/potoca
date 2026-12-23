// Package semantics exercises statements that read variables and call methods
// that change them, where the Go specification fixes the order. The
// differential test compares the extracted model with compiled code. Where the
// order is open, Potoca refuses the method: see docs/go-subset.md.
package semantics

type Meter struct {
	N, K int
	Arr  [3]int
}

func (m *Meter) inc() int   { m.N++; return m.N }
func (m *Meter) reset() int { m.N = 0; return 5 }
func join(a, b int) int     { return a*10 + b }

// Operand reads N for the first call, which runs before the second.
func (m *Meter) Operand() int { return join(m.N, 2)*100 + m.inc() }

// Calls run from left to right.
func (m *Meter) Calls() int { return join(m.inc(), m.reset())*10 + m.inc() }

// ShortCircuit evaluates the right operand after the left one, if at all.
func (m *Meter) ShortCircuit() bool { return m.N > 1 && m.inc() > 2 || m.N == 2 }

// Logical compares two values; the first is complete before the call runs.
func (m *Meter) Logical() bool { return (m.N > 1 || m.K > 1) == (m.inc() > 2) }

// Unrelated reads a field the call leaves alone.
func (m *Meter) Unrelated() int { return m.K*10 + m.inc() }

// Separate reads N in a statement of its own.
func (m *Meter) Separate() int {
	n := m.N
	return n*10 + m.inc()
}

// Cases evaluates the tag once, then each case in turn.
func (m *Meter) Cases() int {
	switch m.N {
	case m.inc() - 2:
		return 1
	case m.N - 1:
		return 2
	}
	return 3
}

// Store assigns after the call.
func (m *Meter) Store(i int) {
	m.Arr[i] = m.inc()
	m.K = m.reset()
}
