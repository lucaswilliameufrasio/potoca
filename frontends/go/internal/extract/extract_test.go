package extract

import (
	"encoding/json"
	"os"
	"path/filepath"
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
		"Bitwise":         "go.unsupported.bitwise",
		"StartsGoroutine": "go.unsupported",
		"CallsMethod":     "go.unsupported",
		"Recovers":        "go.unsupported.recover",
		"ValueReceiver":   "go.unsupported.copy", // Odd has unmodelled fields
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

func extractCalls(t *testing.T, typ string, methods ...string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: ".", Pattern: "./testdata/calls", TypeName: typ, Methods: methods})
	if err != nil {
		t.Fatalf("extract: %v", err)
	}
	return m
}

// ops lists the shared-state operations of a procedure with the function each
// one belongs to, in block order.
func ops(p *ir.Procedure) []string {
	var out []string
	for _, b := range p.Blocks {
		for _, ins := range b.Instrs {
			op := ins["op"].(string)
			switch op {
			case "load", "store", "lock", "unlock", "run_defers":
			default:
				continue
			}
			fn := p.Name
			if id := ins["span"].(ir.Span).Call; id != 0 {
				fn = p.Calls[id-1].Function
			}
			out = append(out, op+" "+fn)
		}
	}
	return out
}

func TestCallsAreInlined(t *testing.T) {
	m := extractCalls(t, "S")
	for _, d := range m.Diagnostics {
		if d.Severity == "error" {
			t.Errorf("unexpected diagnostic: %+v", d)
		}
	}
	for _, p := range m.Procedures {
		if !p.Supported {
			t.Errorf("%s should be supported", p.Name)
		}
		for i, b := range p.Blocks {
			if b.ID != i || b.Term == nil {
				t.Errorf("%s: block %d has id %d, terminator %v", p.Name, i, b.ID, b.Term)
			}
		}
	}
	// A sentinel of another package is declared under a qualified name.
	found := false
	for _, e := range m.Errors {
		found = found || e.ID == "limits.ErrTooMany"
	}
	if !found {
		t.Errorf("limits.ErrTooMany is not declared: %+v", m.Errors)
	}
}

func TestCallContextIsAStack(t *testing.T) {
	p := proc(extractCalls(t, "S", "Nested"), "Nested")
	var chain []string
	for _, b := range p.Blocks {
		for _, ins := range b.Instrs {
			if ins["op"] != "store" {
				continue
			}
			for id := ins["span"].(ir.Span).Call; id != 0; id = p.Calls[id-1].Site.Call {
				chain = append(chain, p.Calls[id-1].Function)
			}
		}
	}
	if got := strings.Join(chain, " < "); got != "(*S).inner < (*S).outer" {
		t.Errorf("call stack of the store: %s", got)
	}
}

func TestSharedAccessesInCalleesStaySeparate(t *testing.T) {
	p := proc(extractCalls(t, "S", "Locked"), "Locked")
	got := strings.Join(ops(p), ", ")
	one := "lock (*S).get, load (*S).get, unlock (*S).get"
	if got != one+", "+one {
		t.Errorf("operations of two calls: %s", got)
	}
}

func TestConditionalDefersUseAFlag(t *testing.T) {
	m := extractCalls(t, "S", "Conditional", "Closure")
	if p := proc(m, "Conditional"); len(p.Locals) != 1 || p.Locals[0].Name != "defer registered" || !p.DefersEffects {
		t.Errorf("Conditional: locals %+v, defers_effects %v", p.Locals, p.DefersEffects)
	}
	for _, l := range proc(m, "Closure").Locals {
		if l.Name == "defer registered" {
			t.Error("Closure: the defer dominates the return, so it needs no flag")
		}
	}
}

func TestUnsupportedCallsAreExplicit(t *testing.T) {
	cases := map[string][2]string{
		"Direct":          {"go.unsupported.recursion", "(*Bad).Direct → (*Bad).Direct"},
		"Mutual":          {"go.unsupported.recursion", "(*Bad).ping → (*Bad).pong → (*Bad).ping"},
		"Interface":       {"go.unsupported.call", "through an interface"},
		"FuncValue":       {"go.unsupported.call", "function value"},
		"Stdlib":          {"go.unsupported.call", "strconv.Itoa"},
		"LoopDefer":       {"go.unsupported.defer", "inside a loop"},
		"StoredPointer":   {"go.unsupported", ""},
		"EscapingClosure": {"go.unsupported.closure", ""},
		"Deep":            {"go.unsupported.bitwise", "in (*Bad).level2, called at testdata/calls/calls.go:"},
	}
	for method, want := range cases {
		m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/calls", TypeName: "Bad", Methods: []string{method}})
		if err != nil {
			t.Fatal(err)
		}
		if proc(m, method).Supported {
			t.Errorf("%s must not be marked supported", method)
		}
		found := false
		for _, d := range m.Diagnostics {
			if d.Procedure == method && strings.HasPrefix(d.Code, want[0]) && strings.Contains(d.Message, want[1]) && d.Span.Line > 0 {
				found = true
			}
		}
		if !found {
			t.Errorf("%s: no %s diagnostic mentioning %q in %+v", method, want[0], want[1], m.Diagnostics)
		}
	}
}

func TestCalleeCanChangeAFreshValue(t *testing.T) {
	m := extractCalls(t, "Bad", "Other")
	p := proc(m, "Other")
	if !p.Supported {
		t.Fatalf("Other should be supported: %+v", m.Diagnostics)
	}
	for _, op := range ops(p) {
		if strings.HasPrefix(op, "store ") {
			t.Error("Other must not write to the receiver")
		}
	}
}

func TestSourceHashCoversCalledPackages(t *testing.T) {
	dir := mustAbs(t, ".")
	opts := Options{Dir: dir, Pattern: "./testdata/calls", TypeName: "S", Methods: []string{"Nested"}}
	before, err := Extract(opts)
	if err != nil {
		t.Fatal(err)
	}
	file := filepath.Join(dir, "testdata/calls/limits/limits.go")
	src, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	opts.Overlay = map[string][]byte{file: []byte(strings.Replace(string(src), "n > 2", "n > 3", 1))}
	after, err := Extract(opts)
	if err != nil {
		t.Fatal(err)
	}
	if before.SourceHash == after.SourceHash {
		t.Error("changing a called package must change the source hash")
	}
}

func mustAbs(t *testing.T, p string) string {
	t.Helper()
	abs, err := filepath.Abs(p)
	if err != nil {
		t.Fatal(err)
	}
	return abs
}
