// Package correct is an order desk with a string status, a nested struct and
// wrapped errors.
package correct

import (
	"errors"
	"fmt"
	"sync"
)

const (
	Open   = "open"
	Closed = "closed"
)

var (
	ErrClosed = errors.New("desk is closed")
	ErrLimit  = errors.New("limit reached")
)

// Quota limits how many orders one tier may place.
type Quota struct {
	Tier string
	Max  int
	Used int
}

func (q Quota) left() int { return q.Max - q.Used }

type Desk struct {
	mu       sync.Mutex
	Status   string
	Quota    Quota
	Rejected int
}

// Place takes n units from the quota.
func (d *Desk) Place(n int) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	err := d.take(n)
	if errors.Is(err, ErrLimit) && d.Rejected < 2 {
		d.Rejected++
	}
	return err
}

func (d *Desk) take(n int) error {
	if d.Status != Open {
		return fmt.Errorf("place %d: %w", n, ErrClosed)
	}
	if d.Quota.left() < n {
		return fmt.Errorf("place %d for %q: %w", n, d.Quota.Tier, ErrLimit)
	}
	d.Quota.Used += n
	return nil
}

// SetQuota replaces the whole quota, keeping what was used.
func (d *Desk) SetQuota(tier string, max int) {
	d.mu.Lock()
	defer d.mu.Unlock()
	q := Quota{Tier: tier, Max: max}
	if q.Max < d.Quota.Used {
		q.Max = d.Quota.Used
	}
	q.Used = d.Quota.Used
	d.Quota = q
}

// Close stops the desk.
func (d *Desk) Close() {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.Status = Closed
}

// Snapshot copies the quota.
func (d *Desk) Snapshot() Quota {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.Quota
}
