package buggy

import "sync"

// Jobs lets Close wait for the jobs that were started.
type Jobs struct {
	mu      sync.Mutex
	wg      sync.WaitGroup
	Running int
	Closing bool
	Stopped bool
}

func (j *Jobs) Start() bool {
	j.mu.Lock()
	if j.Closing {
		j.mu.Unlock()
		return false
	}
	j.Running++
	j.mu.Unlock()
	j.wg.Add(1) // BUG: Close may already be waiting
	return true
}

func (j *Jobs) Finish() {
	j.mu.Lock()
	defer j.mu.Unlock()
	// BUG: does not check that a job is running
	j.Running--
	j.wg.Done()
}

func (j *Jobs) Close() {
	j.mu.Lock()
	defer j.mu.Unlock()
	j.Closing = true
	j.wg.Wait() // BUG: Finish needs the mutex to end the wait
	j.Stopped = true
}
