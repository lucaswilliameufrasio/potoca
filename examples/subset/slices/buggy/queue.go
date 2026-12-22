// Package buggy is the queue of ../correct with seeded defects, each marked
// BUG.
package buggy

import (
	"errors"
	"sync"
)

const Limit = 2

var ErrFull = errors.New("queue is full")

type Job struct {
	ID    int
	Owner string
}

type Queue struct {
	mu   sync.Mutex
	Jobs []Job
	// Saved is the checkpoint, and SavedID the first job in it (0 if none).
	Saved   []Job
	SavedID int
}

func (q *Queue) Push(id int) error {
	q.mu.Lock()
	defer q.mu.Unlock()
	if len(q.Jobs) >= Limit {
		return ErrFull
	}
	q.Jobs = append(q.Jobs, Job{ID: id, Owner: "me"})
	return nil
}

// Pop removes the oldest job and reuses its place.
func (q *Queue) Pop() (Job, bool) {
	q.mu.Lock()
	defer q.mu.Unlock()
	if len(q.Jobs) == 0 {
		return Job{}, false
	}
	first := q.Jobs[0]
	q.Jobs = append(q.Jobs[:0], q.Jobs[1:]...)
	return first, true
}

// Save makes a checkpoint.
func (q *Queue) Save() {
	q.mu.Lock()
	defer q.mu.Unlock()
	// BUG: the checkpoint shares the array that Pop shifts in place.
	q.Saved = q.Jobs
	q.SavedID = first(q.Saved)
}

func first(jobs []Job) int {
	if len(jobs) == 0 {
		return 0
	}
	return jobs[0].ID
}

// BUG: no lock.
func (q *Queue) Peek() int {
	return first(q.Jobs)
}
