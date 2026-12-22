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

	// Verify positives and support levels.
	wantSupport := map[string]string{
		"RetryWorker":    "supported",
		"Wallet":         "supported",
		"PartialCounter": "partial",
		"LeaseCache":     "unsupported",
		"DedupStore":     "unsupported",
		"AtomicFlag":     "unsupported",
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
