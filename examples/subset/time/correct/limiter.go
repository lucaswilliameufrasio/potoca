// Package correct holds a rate limiter and a session that expires.
package correct

import (
	"sync"
	"time"
)

const (
	Burst  = 2
	Period = time.Minute
)

// Limiter lets Burst calls through, and one more for each Period that passed.
type Limiter struct {
	mu     sync.Mutex
	Tokens int
	Last   time.Time
}

// NewLimiter returns a full limiter.
func NewLimiter() *Limiter { return &Limiter{Tokens: Burst, Last: time.Now()} }

// Allow takes a token if there is one.
func (l *Limiter) Allow() bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	now := time.Now()
	l.Tokens += int(now.Sub(l.Last) / Period)
	if l.Tokens > Burst {
		l.Tokens = Burst
	}
	l.Last = now
	if l.Tokens == 0 {
		return false
	}
	l.Tokens--
	return true
}
