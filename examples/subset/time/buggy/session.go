package buggy

import "time"

const (
	Idle   = 5 * time.Minute
	MaxAge = 10 * time.Minute
)

// Session ends after Idle without use, and MaxAge after it was opened.
type Session struct {
	Until time.Time
	Limit time.Time
}

// Open starts the session.
func (s *Session) Open() {
	now := time.Now()
	s.Until = now.Add(Idle)
	s.Limit = now.Add(MaxAge)
}

// Touch keeps the session open, and reports whether it still was.
func (s *Session) Touch() bool {
	now := time.Now()
	if !now.Before(s.Until) {
		return false
	}
	s.Until = now.Add(Idle)
	// Wrong: nothing looks at Limit, so a busy session never ends.
	return true
}
