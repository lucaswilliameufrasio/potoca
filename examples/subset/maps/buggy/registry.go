// Package buggy is the registry of ../correct with seeded defects, each
// marked BUG.
package buggy

import "sync"

type Lease struct {
	Owner string
	Until int
}

type Registry struct {
	mu     sync.Mutex
	Leases map[string]Lease
	// Active counts the leases.
	Active int
	// Swept is the time of the last Expire. Calls that waited for the lock
	// may bring an older time, so it is also the earliest time in use.
	Swept int
}

func (r *Registry) Acquire(name, owner string, now int) bool {
	r.mu.Lock()
	defer r.mu.Unlock()
	now = r.latest(now)
	// BUG: the map may be nil.
	old, taken := r.Leases[name]
	if taken && old.Until > now {
		return false
	}
	r.Leases[name] = Lease{Owner: owner, Until: now + 1}
	if !taken {
		r.Active++
	}
	return true
}

func (r *Registry) Release(name, owner string) bool {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.Leases[name].Owner != owner {
		return false
	}
	delete(r.Leases, name)
	r.Active--
	return true
}

func (r *Registry) Expire(now int) (removed int) {
	r.mu.Lock()
	defer r.mu.Unlock()
	now = r.latest(now)
	for name, l := range r.Leases {
		if l.Until <= now {
			delete(r.Leases, name)
			removed++
			break // BUG: other leases may have expired too
		}
	}
	r.Active -= removed
	r.Swept = now
	return removed
}

// BUG: no lock.
func (r *Registry) Owner(name string) string {
	return r.Leases[name].Owner
}

func (r *Registry) latest(now int) int {
	if now < r.Swept {
		return r.Swept
	}
	return now
}
