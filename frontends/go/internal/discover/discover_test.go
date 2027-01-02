package discover

import (
	"bytes"
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

func TestCorpusGolden(t *testing.T) {
	rep, err := Run(Options{
		Dir:      ".",
		Patterns: []string{"./testdata/corpus"},
	})
	if err != nil {
		t.Fatalf("discover failed: %v", err)
	}

	got, err := json.MarshalIndent(rep, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	got = append(got, '\n')

	goldenPath := filepath.Join("testdata", "corpus.golden.json")
	if os.Getenv("UPDATE_GOLDEN") == "1" {
		if err := os.WriteFile(goldenPath, got, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want, err := os.ReadFile(goldenPath)
	if err != nil {
		t.Fatalf("read golden %s (run with UPDATE_GOLDEN=1 to create): %v\ngot:\n%s", goldenPath, err, got)
	}
	if !bytes.Equal(got, want) {
		t.Errorf("golden mismatch for %s:\n--- want ---\n%s\n--- got ---\n%s", goldenPath, want, got)
	}

	// Verify negatives are absent.
	found := map[string]Candidate{}
	for _, c := range rep.Candidates {
		found[c.Type] = c
	}
	for _, neg := range []string{"OrderDTO", "AppConfig", "Point", "Formatter"} {
		if c, ok := found[neg]; ok {
			t.Errorf("false positive: negative fixture %s was reported as %s (%s)", neg, c.Category, c.Reason)
		}
	}

	// Verify positives and support levels under the Go subset
	// (static calls, maps, strings, sync/atomic and time.Time are supported; channels and calendar dates are not).
	wantSupport := map[string]string{
		"RetryWorker":    "supported",
		"Wallet":         "supported",
		"PartialCounter": "partial",
		"LeaseCache":     "supported",
		"CalendarLease":  "unsupported",
		"DedupStore":     "supported",
		"AtomicFlag":     "supported",
	}
	for name, sup := range wantSupport {
		c, ok := found[name]
		if !ok {
			t.Errorf("expected candidate %s to be discovered", name)
			continue
		}
		if c.Support != sup {
			t.Errorf("%s: expected support %q, got %q", name, sup, c.Support)
		}
	}
}

func TestExamplesTicketsDiscovery(t *testing.T) {
	ticketsDir := filepath.Join("..", "..", "..", "..", "examples", "tickets")
	rep1, err := Run(Options{Dir: ticketsDir, Patterns: []string{"./..."}})
	if err != nil {
		t.Fatalf("discover examples/tickets failed: %v", err)
	}
	rep2, err := Run(Options{Dir: ticketsDir, Patterns: []string{"./..."}})
	if err != nil {
		t.Fatalf("second discover run failed: %v", err)
	}

	b1, err := json.MarshalIndent(rep1, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	b2, err := json.MarshalIndent(rep2, "", "  ")
	if err != nil {
		t.Fatal(err)
	}
	if !bytes.Equal(b1, b2) {
		t.Fatalf("discover output is not deterministic across runs")
	}

	byKey := map[string]Candidate{}
	for _, c := range rep1.Candidates {
		byKey[c.Package+"."+c.Type] = c
	}

	expected := []string{
		"./buggy/inventory.Inventory",
		"./buggy/payment.Payment",
		"./buggy/reservation.Reservation",
		"./correct/inventory.Inventory",
		"./correct/payment.Payment",
		"./correct/reservation.Reservation",
		"./correct/seats.Map",
		"./racy/inventory.Inventory",
		"./racy/seats.Map",
	}
	for _, key := range expected {
		c, ok := byKey[key]
		if !ok {
			t.Errorf("missing expected candidate %s (got %d candidates)", key, len(rep1.Candidates))
			continue
		}
		if c.Support != "supported" {
			t.Errorf("%s: expected support=supported, got %q", key, c.Support)
		}
		if c.Location.File == "" || c.Location.Line <= 0 {
			t.Errorf("%s: missing source location: %+v", key, c.Location)
		}
	}

	goldenPath := filepath.Join("testdata", "tickets.golden.json")
	got := append(b1, '\n')
	if os.Getenv("UPDATE_GOLDEN") == "1" {
		if err := os.WriteFile(goldenPath, got, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	want, err := os.ReadFile(goldenPath)
	if err != nil {
		t.Fatalf("read golden %s: %v\ngot:\n%s", goldenPath, err, got)
	}
	if !bytes.Equal(got, want) {
		t.Errorf("golden mismatch for %s:\n--- want ---\n%s\n--- got ---\n%s", goldenPath, want, got)
	}
}

func TestTypeCheckErrorFails(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "go.mod"), []byte("module example.com/broken\n\ngo 1.22\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "broken.go"), []byte("package broken\nvar x int = \"not an int\"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	_, err := Run(Options{Dir: dir, Patterns: []string{"./..."}})
	if err == nil {
		t.Fatal("expected error when package fails to type-check")
	}
}

func TestEdgeCasesAndSupportBranches(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "go.mod"), []byte("module example.com/edges\n\ngo 1.22\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	src := `package edges

import (
	"sync"
	"time"
)

type LockAlias = sync.Mutex

// GenericSingle has 1 type parameter -> unsupported.
type GenericSingle[T any] struct {
	mu sync.Mutex
	v  T
}

func (g *GenericSingle[T]) Set(v T) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.v = v
}

// GenericPair has 2 type parameters -> unsupported.
type GenericPair[K comparable, V any] struct {
	mu sync.Mutex
	k  K
	v  V
}

func (g *GenericPair[K, V]) Put(k K, v V) {
	g.mu.Lock()
	defer g.mu.Unlock()
	g.k, g.v = k, v
}

// ValueOnlyMutex has only value-receiver methods -> unsupported.
type ValueOnlyMutex struct {
	mu sync.Mutex
	N  int
}

func (v ValueOnlyMutex) Read() int { return v.N }

// MutexNoMethods has no methods at all -> unsupported.
type MutexNoMethods struct {
	mu LockAlias
	N  int
}

// StringConcatNegative concatenates a string while decrementing an int; must not be counter_stock.
type StringConcatNegative struct {
	Buf  string
	Left int
}

func (s *StringConcatNegative) Append(chunk string) {
	s.Buf += chunk
	s.Left -= len(chunk)
}

// Rebalancer moves units in both directions in one method -> counter_stock.
type Rebalancer struct {
	Primary   int
	Secondary int
}

func (r *Rebalancer) Shift(dir bool, n int) {
	if dir {
		r.Primary -= n
		r.Secondary += n
	} else {
		r.Secondary -= n
		r.Primary += n
	}
}

// ArgTimeCheck uses now.After(t.ExpiresAt) -> time_expiry.
type ArgTimeCheck struct {
	ExpiresAt time.Time
}

func (a *ArgTimeCheck) Valid(now time.Time) bool {
	return !now.After(a.ExpiresAt)
}

// AliasedRecv defines methods via a type alias -> supported.
type AliasedRecv struct {
	mu sync.Mutex
	X  int
}
type aliasedTarget = AliasedRecv

func (a *aliasedTarget) Touch() {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.X++
}

// EmbeddedMutex uses promoted Lock/Unlock calls -> mutex with methods recorded.
type EmbeddedMutex struct {
	sync.Mutex
	X int
}

func (e *EmbeddedMutex) Bump() {
	e.Lock()
	defer e.Unlock()
	e.X++
}
`
	if err := os.WriteFile(filepath.Join(dir, "edges.go"), []byte(src), 0o644); err != nil {
		t.Fatal(err)
	}
	rep, err := Run(Options{Dir: dir, Patterns: []string{"./..."}})
	if err != nil {
		t.Fatalf("discover failed: %v", err)
	}
	byType := map[string]Candidate{}
	for _, c := range rep.Candidates {
		byType[c.Type] = c
	}

	// Negative: string concatenation + int decrement must not produce counter_stock.
	if c, ok := byType["StringConcatNegative"]; ok {
		t.Errorf("false positive StringConcatNegative reported as %s: %s", c.Category, c.Reason)
	}

	// Generic structs (1 and 2 type params) must be unsupported with generic note.
	for _, name := range []string{"GenericSingle", "GenericPair"} {
		c, ok := byType[name]
		if !ok {
			t.Errorf("expected %s to be discovered", name)
			continue
		}
		if c.Support != "unsupported" {
			t.Errorf("%s: expected unsupported, got %q", name, c.Support)
		}
	}

	// Value-receiver-only copying a sync.Mutex is unsupported; no-methods is unsupported.
	if c, ok := byType["ValueOnlyMutex"]; !ok || c.Support != "unsupported" {
		t.Errorf("ValueOnlyMutex: expected unsupported, got %+v", c)
	}
	if c, ok := byType["MutexNoMethods"]; !ok || c.Support != "unsupported" {
		t.Errorf("MutexNoMethods: expected unsupported, got %+v", c)
	}

	// Bidirectional transfer detected as counter_stock and supported.
	if c, ok := byType["Rebalancer"]; !ok || c.Category != "counter_stock" || c.Support != "supported" {
		t.Errorf("Rebalancer: expected supported counter_stock, got %+v", c)
	}

	// now.After(a.ExpiresAt) detected as time_expiry.
	if c, ok := byType["ArgTimeCheck"]; !ok || c.Category != "time_expiry" {
		t.Errorf("ArgTimeCheck: expected time_expiry, got %+v", c)
	}

	// Type alias receiver & aliased mutex field detected and supported.
	if c, ok := byType["AliasedRecv"]; !ok || c.Category != "mutex" || c.Support != "supported" {
		t.Errorf("AliasedRecv: expected supported mutex, got %+v", c)
	}

	// Embedded sync.Mutex promoted Lock/Unlock records Bump in match methods.
	if c, ok := byType["EmbeddedMutex"]; !ok {
		t.Errorf("EmbeddedMutex: expected discovery")
	} else if len(c.Matches) == 0 || len(c.Matches[0].Methods) != 1 || c.Matches[0].Methods[0] != "Bump" {
		t.Errorf("EmbeddedMutex: expected promoted method Bump in mutex match, got %+v", c.Matches)
	}
}

func TestFindTypesIncludesNonHeuristicAndAmbiguousTypes(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "go.mod"), []byte("module example.com/ft\n\ngo 1.24\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(dir, "a"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(dir, "b"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "a", "a.go"), []byte("package a\ntype Plain struct{ On bool }\ntype Shared struct{ On bool }\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "b", "b.go"), []byte("package b\nimport \"sync\"\ntype Shared struct{ mu sync.Mutex; N int }\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	plain, err := FindTypes(Options{Dir: dir}, "Plain")
	if err != nil {
		t.Fatalf("FindTypes(Plain): %v", err)
	}
	if len(plain.Matches) != 1 || plain.Matches[0].Package != "./a" {
		t.Fatalf("expected 1 match ./a for Plain, got %+v", plain.Matches)
	}

	shared, err := FindTypes(Options{Dir: dir}, "Shared")
	if err != nil {
		t.Fatalf("FindTypes(Shared): %v", err)
	}
	if len(shared.Matches) != 2 || shared.Matches[0].Package != "./a" || shared.Matches[1].Package != "./b" {
		t.Fatalf("expected 2 matches [./a, ./b] for Shared, got %+v", shared.Matches)
	}
}
