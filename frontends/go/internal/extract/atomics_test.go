package extract

import (
	"slices"
	"strings"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractSyncs(t *testing.T, typ string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/syncs", TypeName: typ})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func TestReaderWriterLocks(t *testing.T) {
	m := extractSyncs(t, "Good")
	names := func(name string) (out []string) {
		for _, b := range proc(m, name).Blocks {
			for _, ins := range b.Instrs {
				if op := ins["op"].(string); op != "let" && !strings.HasSuffix(op, "_local") {
					out = append(out, op)
				}
			}
		}
		return out
	}
	if got := names("Read"); !slices.Equal(got, []string{"lock_shared", "load", "unlock_shared"}) {
		t.Errorf("Read: %v", got)
	}
	// Waiting for other writers and waiting for readers are separate steps.
	if got := names("Write"); !slices.Equal(got, []string{"announce_lock", "lock", "store", "unlock"}) {
		t.Errorf("Write: %v", got)
	}
	if proc(m, "Read").DefersEffects {
		t.Error("a deferred RUnlock only unlocks")
	}
}

func TestWaitGroups(t *testing.T) {
	m := extractSyncs(t, "Good")
	p := proc(m, "Group")
	adds := instrs(p, "group_add")
	if !p.Supported || len(adds) != 2 || len(instrs(p, "group_wait")) != 1 {
		t.Fatalf("Group: %+v", p.Blocks)
	}
	// Done is Add(-1), run last here.
	if got := adds[1]["delta"].(ir.Obj)["value"].(ir.Obj)["value"]; got != "-1" {
		t.Errorf("Done adds %v", got)
	}
}

func TestAtomicsAreOneOperation(t *testing.T) {
	m := extractSyncs(t, "Good")
	for _, name := range []string{"Add", "Load", "Store", "Swap", "CAS", "Function"} {
		p := proc(m, name)
		if !p.Supported || len(instrs(p, "atomic")) != 1 || len(instrs(p, "load"))+len(instrs(p, "store")) != 0 {
			t.Errorf("%s: want exactly one atomic operation: %+v", name, p.Blocks)
		}
	}
	for _, f := range m.State.Fields {
		if f.Atomic != (f.Name == "N") {
			t.Errorf("field %s: atomic is %v", f.Name, f.Atomic)
		}
	}
}

func TestUnsupportedSyncIsExplicit(t *testing.T) {
	m := extractSyncs(t, "Bad")
	for method, code := range map[string]string{
		"Try":        "go.unsupported.call",
		"Locker":     "go.unsupported.",
		"Bits":       "go.unsupported.atomic",
		"Pointer":    "go.unsupported.",
		"Value":      "go.unsupported.",
		"Element":    "go.unsupported.atomic",
		"Wait":       "go.unsupported.call",
		"LocalGroup": "go.unsupported.",
		"Local":      "go.unsupported.atomic",
	} {
		if proc(m, method).Supported {
			t.Errorf("%s must not be marked supported", method)
		}
		found := false
		for _, d := range m.Diagnostics {
			found = found || d.Procedure == method && strings.HasPrefix(d.Code, code) && d.Span.Line > 0
		}
		if !found {
			t.Errorf("%s: no %s diagnostic in %+v", method, code, m.Diagnostics)
		}
	}
}
