package correct

// Queue shows postconditions about slices.
type Queue struct {
	Items []int
}

// Push returns the new length.
func (q *Queue) Push(v int) int {
	q.Items = append(q.Items, v)
	return len(q.Items)
}

// Snapshot returns a copy that later calls do not change.
func (q *Queue) Snapshot() []int {
	out := make([]int, len(q.Items))
	copy(out, q.Items)
	return out
}
