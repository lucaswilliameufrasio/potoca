package extract

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractSample(t *testing.T, typ string, methods ...string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: ".", Pattern: "./testdata/sample", TypeName: typ, Methods: methods})
	if err != nil {
		t.Fatalf("extract: %v", err)
	}
	return m
}

func proc(m *ir.Module, name string) *ir.Procedure {
	for _, p := range m.Procedures {
		if p.Name == name {
			return p
		}
	}
	return nil
}

func TestSupportedSubsetHasNoDiagnostics(t *testing.T) {
	m := extractSample(t, "Counter", "Inc", "Half", "Switch")
	for _, name := range []string{"Inc", "Half", "Switch"} {
		p := proc(m, name)
		if p == nil || !p.Supported {
			t.Fatalf("%s should be supported: %+v", name, m.Diagnostics)
		}
	}
	for _, d := range m.Diagnostics {
		if d.Severity == "error" {
			t.Errorf("unexpected error diagnostic: %+v", d)
		}
	}
	if m.State.Name != "Counter" || len(m.State.Fields) != 4 {
		t.Errorf("state: %+v", m.State)
	}
	// Output must be valid JSON for the Rust side.
	if _, err := json.Marshal(m); err != nil {
		t.Fatal(err)
	}
}

func TestEveryAccessIsAVisibleOperation(t *testing.T) {
	m := extractSample(t, "Counter", "Inc")
	b, _ := json.Marshal(proc(m, "Inc"))
	s := string(b)
	for _, op := range []string{`"op":"lock"`, `"op":"defer_unlock"`, `"op":"run_defers"`, `"op":"load"`, `"op":"store"`, `"op":"panic_if"`} {
		if !strings.Contains(s, op) {
			t.Errorf("Inc should contain %s", op)
		}
	}
}

func TestUnsupportedConstructsAreExplicit(t *testing.T) {
	cases := map[string]string{
		"UsesMap":         "go.",
		"UsesChannel":     "go.unsupported",
		"CallsHelper":     "go.unsupported.call",
		"Bitwise":         "go.unsupported.bitwise",
		"StartsGoroutine": "go.unsupported",
		"CallsMethod":     "go.unsupported.call",
		"Recovers":        "go.unsupported",
		"ValueReceiver":   "go.unsupported.receiver",
	}
	for method, code := range cases {
		m := extractSample(t, "Odd", method)
		p := proc(m, method)
		if p == nil {
			t.Fatalf("%s missing", method)
		}
		if p.Supported {
			t.Errorf("%s must not be marked supported", method)
		}
		found := false
		for _, d := range m.Diagnostics {
			if d.Procedure == method && strings.HasPrefix(d.Code, code) && d.Span.Line > 0 {
				found = true
			}
		}
		if !found {
			t.Errorf("%s: no %s* diagnostic with a location in %+v", method, code, m.Diagnostics)
		}
	}
}

func TestUnmodelledFieldsAreReported(t *testing.T) {
	m := extractSample(t, "Odd", "Bitwise")
	n := 0
	for _, d := range m.Diagnostics {
		if d.Code == "go.unmodelled.field" {
			n++
		}
	}
	if n != 2 {
		t.Errorf("want 2 unmodelled fields (M, Ch), got %d: %+v", n, m.Diagnostics)
	}
}

func TestDeterministicOutput(t *testing.T) {
	a, _ := json.Marshal(extractSample(t, "Counter"))
	b, _ := json.Marshal(extractSample(t, "Counter"))
	if string(a) != string(b) {
		t.Error("extraction is not deterministic")
	}
}
