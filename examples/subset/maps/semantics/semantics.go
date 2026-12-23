// Package semantics exercises the corners of Go's maps for the differential
// test, which compares the extracted model with the compiled code.
package semantics

type Point struct {
	X    int8
	Name string
}

type Atlas struct {
	Counts map[string]int
	Other  map[string]int
	Points map[int]Point
	Set    map[bool]struct{}
	Trail  []string
}

// Add panics while Counts is nil.
func (a *Atlas) Add(k string) int {
	a.Counts[k]++
	return a.Counts[k]
}

func (a *Atlas) Get(k string) (int, bool) {
	n, ok := a.Counts[k]
	return n, ok
}

func (a *Atlas) Remove(k string) int {
	delete(a.Counts, k)
	return len(a.Counts)
}

// Reset tells nil from empty.
func (a *Atlas) Reset(how int) bool {
	switch how {
	case 0:
		a.Counts = nil
	case 1:
		a.Counts = map[string]int{}
	case 2:
		a.Counts = map[string]int{"a": 1, "b": 2}
	}
	return a.Counts == nil
}

// Share makes both fields name one map.
func (a *Atlas) Share() { a.Other = a.Counts }

func (a *Atlas) Place(id int, name string) Point {
	old := a.Points[id]
	if a.Points == nil {
		a.Points = make(map[int]Point, 4)
	}
	p := Point{X: int8(id), Name: name}
	a.Points[id] = p
	p.Name = "changed"
	return old
}

func (a *Atlas) Mark(b bool) (known bool) {
	if a.Set == nil {
		a.Set = make(map[bool]struct{})
	}
	_, known = a.Set[b]
	a.Set[b] = struct{}{}
	return known
}

func (a *Atlas) Sum() (total int) {
	for _, n := range a.Counts {
		total += n
	}
	return total
}

// First depends on the order of the iteration.
func (a *Atlas) First() string {
	for k := range a.Counts {
		return k
	}
	return ""
}

// Walk records the order.
func (a *Atlas) Walk() {
	a.Trail = nil
	for k := range a.Counts {
		a.Trail = append(a.Trail, k)
	}
}

// Prune deletes the other keys: only the first one is visited.
func (a *Atlas) Prune() (visits int) {
	for k := range a.Counts {
		visits++
		for other := range a.Counts {
			if other != k {
				delete(a.Counts, other)
			}
		}
	}
	return visits
}

// Extend adds a key, which the loop may or may not visit.
func (a *Atlas) Extend(k string) (visits int) {
	for range a.Counts {
		visits++
		a.Counts[k] = 9
	}
	return visits
}

// Readd deletes the current key and adds it again: a new entry.
func (a *Atlas) Readd() (visits int) {
	for k, n := range a.Counts {
		if visits++; visits > 3 {
			break
		}
		delete(a.Counts, k)
		a.Counts[k] = n
	}
	return visits
}

func (a *Atlas) Copy() map[string]int {
	out := make(map[string]int)
	for k, n := range a.Counts {
		out[k] = n
	}
	return out
}
