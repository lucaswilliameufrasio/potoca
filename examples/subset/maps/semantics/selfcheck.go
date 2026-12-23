package semantics

// SelfCheck compares maps with what the Go specification says about them.
// The differential test runs it in Go; TLC proves the same about the model,
// for every order an iteration can take.
type SelfCheck struct {
	Wrong bool
}

func (c *SelfCheck) expect(ok bool) {
	if !ok {
		c.Wrong = true
	}
}

func (c *SelfCheck) Nil() {
	var m map[int]string
	v, ok := m[1]
	c.expect(m == nil && len(m) == 0 && v == "" && !ok)
	delete(m, 1)
	for range m {
		c.expect(false)
	}
	e := map[int]string{}
	c.expect(e != nil && len(e) == 0)
}

func (c *SelfCheck) References() {
	m := map[int]string{1: "a"}
	n := m
	n[2] = "b"
	c.expect(len(m) == 2 && m[2] == "b")
	delete(m, 1)
	_, ok := n[1]
	c.expect(!ok && len(n) == 1)
	n = map[int]string{}
	c.expect(len(m) == 1)
}

func (c *SelfCheck) VisitsEachKeyOnce() {
	m := map[int]int{1: 10, 2: 20, 3: 30}
	seen := map[int]bool{}
	for k, v := range m {
		c.expect(!seen[k] && v == k*10)
		seen[k] = true
	}
	c.expect(len(seen) == 3)
}

func (c *SelfCheck) DeletedKeysAreNotVisited() {
	m := map[int]int{1: 1, 2: 2, 3: 3}
	n := 0
	for k := range m {
		n++
		c.expect(m[k] == k)
		delete(m, 1)
		delete(m, 2)
		delete(m, 3)
	}
	c.expect(n == 1 && len(m) == 0)
}

func (c *SelfCheck) AddedKeysMayBeVisited() {
	m := map[int]int{1: 1}
	n := 0
	for range m {
		n++
		m[2] = 2
	}
	c.expect((n == 1 || n == 2) && len(m) == 2)
}
