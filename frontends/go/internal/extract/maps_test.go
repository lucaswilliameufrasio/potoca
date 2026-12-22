package extract

import (
	"strings"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractMaps(t *testing.T, typ string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/maps", TypeName: typ})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func TestMapsAreSupported(t *testing.T) {
	m := extractMaps(t, "Good")
	for _, p := range m.Procedures {
		if !p.Supported {
			t.Errorf("%s should be supported: %+v", p.Name, m.Diagnostics)
		}
	}
	for name, op := range map[string]string{
		"Get": "map_get", "Find": "map_get", "Has": "map_get", "Put": "map_set", "Drop": "map_delete",
		"Init": "make_map", "Len": "map_len", "Sum": "map_next", "First": "map_range",
	} {
		if n := len(instrs(proc(m, name), op)); n != 1 {
			t.Errorf("%s: %d %s instructions, want 1", name, n, op)
		}
	}
	if n := len(instrs(proc(m, "Put"), "panic_if")); n != 1 {
		t.Errorf("Put: %d nil checks, want 1", n)
	}
	if get := instrs(proc(m, "Get"), "map_get")[0]; get["ok"] != nil {
		t.Errorf("Get does not ask whether the key exists: %v", get)
	}
	if get := instrs(proc(m, "Has"), "map_get")[0]; get["ok"] == nil {
		t.Errorf("Has asks whether the key exists: %v", get)
	}
	found := false
	for _, d := range m.Diagnostics {
		found = found || d.Code == "go.assumption.returned-map"
	}
	if !found {
		t.Error("All returns a map of the receiver: that is an assumption")
	}
}

func TestUnsupportedMapsAreExplicit(t *testing.T) {
	m := extractMaps(t, "Bad")
	for method, code := range map[string]string{
		"Slices":      "go.unsupported.access",
		"Pointers":    "go.unsupported.access",
		"StructKeys":  "go.unsupported.access",
		"Errors":      "go.unsupported.access",
		"CopyPartial": "go.unsupported.copy",
		"Clear":       "go.unsupported.call",
		"Param":       "go.unsupported.param",
		"RangeString": "go.unsupported.string",
		"Unlocks":     "go.unsupported.map",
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
