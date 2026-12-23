package semantics

// SelfCheck compares slices with what the Go specification says they hold.
// The differential test runs it in Go; TLC proves the same about the model.
type SelfCheck struct {
	Wrong bool
}

func equal(a []int, b ...int) bool {
	if len(a) != len(b) {
		return false
	}
	for i := range a {
		if a[i] != b[i] {
			return false
		}
	}
	return true
}

func (c *SelfCheck) expect(ok bool) {
	if !ok {
		c.Wrong = true
	}
}

func (c *SelfCheck) NilAndEmpty() {
	var s []int
	c.expect(s == nil && len(s) == 0)
	c.expect(s[:0] == nil)
	c.expect(append(s, s...) == nil)
	e := []int{}
	c.expect(e != nil && len(e) == 0)
	c.expect(append(e, s...) != nil)
	c.expect([]int{1}[1:] != nil)
}

func (c *SelfCheck) Aliasing() {
	a := []int{1, 2, 3}
	b := a[:2]
	b[0] = 7
	c.expect(equal(a, 7, 2, 3))
	b = append(b, 8) // fits: overwrites a[2]
	c.expect(equal(a, 7, 2, 8) && equal(b, 7, 2, 8))
	b = append(b, 9) // does not fit: moves
	b[0] = 1
	c.expect(equal(a, 7, 2, 8) && equal(b, 1, 2, 8, 9))
	d := a[:1:1]
	d = append(d, 5)
	c.expect(equal(a, 7, 2, 8) && equal(d, 7, 5))
	c.expect(equal(a[1:][:2], 2, 8))
}

func (c *SelfCheck) Overlap() {
	s := []int{1, 2, 3, 4}
	copy(s[1:], s)
	c.expect(equal(s, 1, 1, 2, 3))
	copy(s, s[1:])
	c.expect(equal(s, 1, 2, 3, 3))
	s = append(s[:1], s[2:]...)
	c.expect(equal(s, 1, 3, 3))
	c.expect(copy(s, []int{4}) == 1 && equal(s, 4, 3, 3))
}

func (c *SelfCheck) Structs() {
	s := []Item{{ID: 1}, {ID: 2, Tags: [2]string{"a", "b"}}}
	x := s[1]
	s[1].Tags[0] = "c"
	c.expect(x.Tags[0] == "a" && s[1].Tags == [2]string{"c", "b"})
	t := append(s, x)
	t[0].ID = 5
	c.expect(s[0].ID == 1 && t[2] == x && len(t) == 3)
}

func (c *SelfCheck) Made(n int) {
	s := make([]int, n, 3)
	t := append(s, 1)
	u := append(s, 2) // the same slot
	c.expect(len(s) == n && t[n] == 2 && u[n] == 2)
	c.expect(sum(s[:3]...) == 2)
}
