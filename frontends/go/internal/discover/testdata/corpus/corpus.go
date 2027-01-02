// Package corpus contains positive and negative test fixtures for discover.
package corpus

import (
	"errors"
	"sync"
	"sync/atomic"
	"time"
)

var (
	ErrFull      = errors.New("full")
	ErrExhausted = errors.New("retries exhausted")
	ErrNoFunds   = errors.New("insufficient funds")
	ErrExpired   = errors.New("lease expired")
	ErrDuplicate = errors.New("duplicate request")
)

// --- Positive cases ---

// JobState is an integer enum for state machine discovery.
type JobState int

const (
	JobPending JobState = iota
	JobRunning
	JobDone
	JobFailed
)

// RetryWorker exercises state_machine + retry (fully supported).
type RetryWorker struct {
	State       JobState
	Attempts    int
	MaxAttempts int
}

func (w *RetryWorker) Start() error {
	if w.State != JobPending {
		return ErrFull
	}
	w.State = JobRunning
	return nil
}

func (w *RetryWorker) Fail() error {
	if w.State != JobRunning {
		return ErrFull
	}
	if w.Attempts >= w.MaxAttempts {
		w.State = JobFailed
		return ErrExhausted
	}
	w.Attempts++
	w.State = JobPending
	return nil
}

// Wallet exercises money + counter_stock + mutex (fully supported).
type Wallet struct {
	mu      sync.Mutex
	Balance int
	Held    int
}

func (w *Wallet) Hold(amount int) error {
	w.mu.Lock()
	defer w.mu.Unlock()
	if amount <= 0 || w.Balance < amount {
		return ErrNoFunds
	}
	w.Balance -= amount
	w.Held += amount
	return nil
}

func (w *Wallet) Release(amount int) error {
	w.mu.Lock()
	defer w.mu.Unlock()
	if amount <= 0 || w.Held < amount {
		return ErrNoFunds
	}
	w.Held -= amount
	w.Balance += amount
	return nil
}

// LeaseCache exercises time_expiry with time.Time.
type LeaseCache struct {
	ExpiresAt time.Time
	Active    bool
}

func (l *LeaseCache) Touch(now time.Time) error {
	if !l.Active || l.ExpiresAt.Before(now) {
		l.Active = false
		return ErrExpired
	}
	return nil
}

// CalendarLease exercises time_expiry with calendar months (unsupported).
type CalendarLease struct {
	ExpiresAt time.Time
}

func (l *CalendarLease) Renew(months int) {
	l.ExpiresAt = l.ExpiresAt.AddDate(0, months, 0)
}

// DedupStore exercises idempotency with a map (supported in V0.2).
type DedupStore struct {
	Seen map[string]bool
}

func (d *DedupStore) Apply(key string) error {
	if d.Seen[key] {
		return ErrDuplicate
	}
	d.Seen[key] = true
	return nil
}

// PartialCounter exercises partial support (supported direct and helper-call methods, plus an unsupported channel method).
type PartialCounter struct {
	Count int
	Limit int
}

func helperBump(x int) int { return x + 1 }

func (c *PartialCounter) Inc() error {
	if c.Count >= c.Limit {
		return ErrFull
	}
	c.Count++
	return nil
}

func (c *PartialCounter) BumpViaHelper() {
	c.Count = helperBump(c.Count)
}

func (c *PartialCounter) Notify(ch chan int) {
	ch <- c.Count
}

// AtomicFlag exercises sync/atomic detection (supported in V0.2).
type AtomicFlag struct {
	ready atomic.Bool
}

func (a *AtomicFlag) Mark() {
	a.ready.Store(true)
}

// --- Negative cases (must NOT be reported) ---

// OrderDTO is a plain data transfer object with tempting field names and no methods.
type OrderDTO struct {
	ID        int
	Status    JobState
	Amount    int
	Balance   int
	LastSeq   int
	Retries   int
	CreatedAt time.Time
	ExpiresAt time.Time
	Available int
	Reserved  int
}

// AppConfig has getter-only methods and never mutates state.
type AppConfig struct {
	Mode       JobState
	MaxRetries int
	Timeout    time.Duration
	Capacity   int
}

func (c *AppConfig) GetMode() JobState         { return c.Mode }
func (c *AppConfig) GetMaxRetries() int        { return c.MaxRetries }
func (c *AppConfig) GetTimeout() time.Duration { return c.Timeout }
func (c *AppConfig) GetCapacity() int          { return c.Capacity }

// Point is a plain value struct with no domain statefulness.
type Point struct {
	X int
	Y int
}

func (p Point) Add(other Point) Point {
	return Point{X: p.X + other.X, Y: p.Y + other.Y}
}

// Formatter is a stateless helper struct with string formatting.
type Formatter struct {
	Prefix string
}

func (f *Formatter) Format(s string) string {
	return f.Prefix + s
}
