package correct

import "sync"

// Jobs lets Close wait for the jobs that were started.
type Jobs struct {
	mu      sync.Mutex
	wg      sync.WaitGroup
	Running int
	Closing bool
	Stopped bool
}

// Start reports false once Close was called, so Add never races with Wait.
func (j *Jobs) Start() bool {
	j.mu.Lock()
	defer j.mu.Unlock()
	if j.Closing {
		return false
	}
	j.wg.Add(1)
	j.Running++
	return true
}

func (j *Jobs) Finish() {
	j.mu.Lock()
	defer j.mu.Unlock()
	if j.Running == 0 {
		return
	}
	j.Running--
	j.wg.Done()
}

func (j *Jobs) Close() {
	j.mu.Lock()
	j.Closing = true
	j.mu.Unlock()
	j.wg.Wait()
	j.mu.Lock()
	j.Stopped = true
	j.mu.Unlock()
}
