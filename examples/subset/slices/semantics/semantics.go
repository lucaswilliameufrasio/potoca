// Package semantics exercises the corners of Go's slices for the differential
// test, which compares the extracted model with the compiled code.
package semantics

type Item struct {
	ID   int8
	Tags [2]string
}

type Box struct {
	Name  string
	Parts []uint8
}

type Bag struct {
	Ints  []int
	Alias []int
	Items []Item
	Box   Box
}

// Append grows by one or two elements.
func (b *Bag) Append(x int, two bool) int {
	if two {
		b.Ints = append(b.Ints, x, x+1)
	} else {
		b.Ints = append(b.Ints, x)
	}
	return len(b.Ints)
}

// Share makes both slices use one array, so later writes may show in both.
func (b *Bag) Share(n int) { b.Alias = b.Ints[:n] }

// Tail starts in the middle of the array.
func (b *Bag) Tail(n int) { b.Alias = b.Ints[n:] }

func (b *Bag) Limit(n int) { b.Alias = b.Ints[:n:n] }

// AppendAlias writes into the shared array if there is room.
func (b *Bag) AppendAlias(x int) { b.Alias = append(b.Alias, x) }

func (b *Bag) Set(i, x int) { b.Ints[i] = x }

func (b *Bag) Get(i int) int { return b.Alias[i] }

// Delete moves the rest down, over itself.
func (b *Bag) Delete(i int) { b.Ints = append(b.Ints[:i], b.Ints[i+1:]...) }

// Insert moves the rest up, over itself.
func (b *Bag) Insert(i, x int) {
	b.Ints = append(b.Ints, 0)
	copy(b.Ints[i+1:], b.Ints[i:])
	b.Ints[i] = x
}

func (b *Bag) AppendSelf() { b.Ints = append(b.Ints[:1], b.Ints...) }

// Clear tells nil from empty.
func (b *Bag) Clear(how int) (wasNil, isNil bool) {
	wasNil = b.Ints == nil
	switch how {
	case 0:
		b.Ints = nil
	case 1:
		b.Ints = []int{}
	case 2:
		b.Ints = b.Ints[:0]
	case 3:
		b.Ints = append([]int(nil), b.Alias...)
	}
	return wasNil, b.Ints == nil
}

func (b *Bag) Make(n, c int) []int {
	s := make([]int, n, c)
	for i := range s {
		s[i] = i + 1
	}
	return append(s, sum(b.Ints...))
}

func sum(xs ...int) (total int) {
	for _, x := range xs {
		total += x
	}
	return total
}

func (b *Bag) AddItem(id int8) []Item {
	it := Item{ID: id, Tags: [2]string{"new"}}
	b.Items = append(b.Items, it, Item{ID: -id})
	it.ID = 9
	last := &b.Items[len(b.Items)-1]
	last.Tags[1] = "last"
	return b.Items
}

func (b *Bag) Repack(x uint8) Box {
	old := b.Box
	b.Box = Box{Name: "box", Parts: append(old.Parts, x)}
	return old
}

// Literal returns a slice with its own array.
func (b *Bag) Literal(x int) []int { return []int{x, 2: x + 1} }

func (b *Bag) Copy() (n int) {
	dst := make([]int, 2)
	n = copy(dst, b.Ints)
	b.Alias = dst
	return n
}
