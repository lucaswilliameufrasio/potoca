// Package semantics exercises time.Time and time.Duration for the
// differential test, which compares the extracted model with compiled code.
package semantics

import "time"

const (
	Short = 30 * time.Second
	Long  = 2 * time.Hour
)

type Stamp struct {
	At   time.Time
	Wait time.Duration
}

type Moments struct {
	At    time.Time
	TTL   time.Duration
	Count int64
	Log   []time.Time
	By    map[string]Stamp
	Pair  [2]time.Duration
}

func (m *Moments) Mark() (time.Time, bool) {
	old := m.At
	m.At = time.Now().UTC()
	return old, old.IsZero()
}

func (m *Moments) Compare(t time.Time) (bool, bool, bool) {
	return m.At.Before(t), m.At.After(t), m.At.Equal(t.Local())
}

func (m *Moments) Age() time.Duration { return time.Since(m.At) }

func (m *Moments) Left() time.Duration { return time.Until(m.At.Add(m.TTL)) }

func (m *Moments) Expired() bool { return !time.Now().Before(m.At.Add(m.TTL)) }

func (m *Moments) Shift(d time.Duration) time.Time {
	m.At = m.At.Add(-d)
	m.Pair[1] = d - m.Pair[0]
	m.Pair[0] += d
	return m.At
}

func (m *Moments) Scale(n int) time.Duration {
	m.TTL = time.Duration(n)*time.Minute + Short*2
	if m.TTL > Long || m.TTL == Short {
		m.TTL = Long
	}
	return 3 * m.TTL
}

func (m *Moments) Halve() time.Duration { return Long / 2 }

func (m *Moments) Minutes(d time.Duration) int64 {
	m.Count = int64((d + Short) / time.Minute)
	return m.Count + int64(d/Short)
}

func (m *Moments) Note(key string) int {
	now := time.Now()
	if len(m.Log) < 2 {
		m.Log = append(m.Log, now)
	}
	if m.By == nil {
		m.By = map[string]Stamp{}
	}
	s := m.By[key]
	s.Wait = now.Sub(s.At)
	s.At = now
	m.By[key] = s
	return len(m.Log)
}

func (m *Moments) Never() (time.Time, time.Duration) { return time.Time{}, 0 }
