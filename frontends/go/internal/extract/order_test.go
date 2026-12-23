package extract

import (
	"go/ast"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractOrder(t *testing.T, typ string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/order", TypeName: typ})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func TestUnspecifiedOrderIsReported(t *testing.T) {
	m := extractOrder(t, "Bad")
	found := map[string]bool{}
	for _, d := range m.Diagnostics {
		if d.Severity != "error" {
			continue
		}
		if d.Code != "go.unsupported.evaluation-order" {
			t.Errorf("%s: unexpected %s: %s", d.Procedure, d.Code, d.Message)
			continue
		}
		if d.Span.Line == 0 {
			t.Errorf("%s: no location", d.Procedure)
		}
		found[d.Procedure] = true
	}
	checked := 0
	for _, p := range m.Procedures {
		if !ast.IsExported(p.Name) {
			continue // a helper: fine on its own
		}
		checked++
		if p.Supported || !found[p.Name] {
			t.Errorf("%s depends on an order Go does not specify: supported %v, reported %v", p.Name, p.Supported, found[p.Name])
		}
	}
	if checked < 35 {
		t.Errorf("only %d methods checked", checked)
	}
}

func TestSpecifiedOrderIsSupported(t *testing.T) {
	m := extractOrder(t, "Good")
	for _, p := range m.Procedures {
		if !p.Supported || len(p.UnorderedReads) > 0 {
			t.Errorf("%s should be supported: %+v", p.Name, p.UnorderedReads)
		}
	}
	for _, d := range m.Diagnostics {
		if d.Severity == "error" {
			t.Errorf("%s: %s: %s", d.Procedure, d.Code, d.Message)
		}
	}
}

func TestOrderThatMattersOnlyWithSeveralCallers(t *testing.T) {
	m := extractOrder(t, "Shared")
	for name, want := range map[string]bool{
		"Around": true, "Release": true, "Wait": true, "Elem": true,
		"Held": false, "HeldPlain": false, "Unwritten": false, "Write": false,
	} {
		p := proc(m, name)
		if !p.Supported {
			t.Errorf("%s: one caller is fine: %+v", name, m.Diagnostics)
		}
		if got := len(p.UnorderedReads) > 0; got != want {
			t.Errorf("%s: unordered reads %+v, want some: %v", name, p.UnorderedReads, want)
		}
	}
}

func TestReaderLocksProtectReads(t *testing.T) {
	m := extractOrder(t, "ReadLocked")
	for name, want := range map[string]bool{"Safe": false, "Unsafe": true, "Maybe": true} {
		if got := len(proc(m, name).UnorderedReads) > 0; got != want {
			t.Errorf("%s: unordered reads %v, want %v", name, got, want)
		}
	}
}
