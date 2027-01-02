// Package times has what the frontend supports of package time, and what it
// must refuse.
package times

import (
	"time"
	tm "time"
)

const TTL = 5 * time.Minute

type Key struct{ At time.Time }

type Box struct {
	At    time.Time
	Wait  time.Duration
	Other time.Duration
	N     int64
	F     float64
	S     string
	Key   Key
	ByAt  map[time.Time]int
	ByD   map[time.Duration]int
	Ptr   *time.Time
	Month time.Month
	Timer *time.Timer
}

func (b *Box) Now()                      { b.At = tm.Now() }
func (b *Box) Age() time.Duration        { return time.Since(b.At) }
func (b *Box) Left() time.Duration       { return time.Until(b.At) }
func (b *Box) Later(d time.Duration)     { b.At = b.At.Add(d).UTC() }
func (b *Box) Late(t time.Time) bool     { return t.After(b.At) && !b.At.IsZero() }
func (b *Box) Seconds(n int)             { b.Wait = time.Duration(n) * time.Second }
func (b *Box) SecondsLast(n int)         { b.Wait = time.Second * time.Duration(n) }
func (b *Box) Backoff(n int64)           { b.Wait = b.Other * time.Duration(n) }
func (b *Box) Whole() int                { return int(b.Wait / time.Second) }
func (b *Box) Double()                   { b.Wait = 2*b.Wait - b.Other/2 }
func (b *Box) Same(d time.Duration) bool { return b.Wait == d || -d < TTL }
func (b *Box) NewKey() Key               { return Key{At: b.At} }

func (b *Box) Identity() bool         { return b.At == time.Time{} }
func (b *Box) KeyIdentity(k Key) bool { return b.Key == k }
func (b *Box) Nanos() int64           { return int64(b.Wait) }
func (b *Box) FromInt(n int64)        { b.Wait = time.Duration(n) }
func (b *Box) Square()                { b.Wait = b.Wait * b.Other }
func (b *Box) BothConverted(n, m int) { b.Wait = time.Duration(n) * time.Duration(m) }
func (b *Box) Ratio() int64           { return int64(b.Wait / b.Other) }
func (b *Box) Remainder()             { b.Wait = b.Wait % time.Second }
func (b *Box) RatioAsDuration() bool  { r := b.Wait / time.Second; b.N = int64(r); return r > b.Other }
func (b *Box) Floats()                { b.F = b.Wait.Seconds() }
func (b *Box) Truncate()              { b.Wait = b.Wait.Truncate(time.Second) }
func (b *Box) Format()                { b.S = b.At.Format(time.RFC3339) }
func (b *Box) Unix()                  { b.N = b.At.Unix() }
func (b *Box) FromUnix()              { b.At = time.Unix(b.N, 0) }
func (b *Box) Date()                  { b.At = b.At.AddDate(0, 1, 0) }
func (b *Box) Keyed()                 { b.ByAt[b.At]++ }
func (b *Box) KeyedD()                { b.ByD[b.Wait]++ }
func (b *Box) Pointer() bool          { return b.Ptr.IsZero() }
func (b *Box) Sleep()                 { time.Sleep(TTL) }
func (b *Box) Shift()                 { b.Wait = b.Wait << 1 }
func (b *Box) Method()                { f := b.At.Before; b.N = 1; _ = f(b.At) }
