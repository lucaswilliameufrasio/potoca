package extract

import (
	"slices"
	"strings"
	"testing"

	"go/types"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractSlices(t *testing.T, typ string, methods ...string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/slices", TypeName: typ, Methods: methods})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func instrs(p *ir.Procedure, op string) []ir.Obj {
	var out []ir.Obj
	for _, b := range p.Blocks {
		for _, ins := range b.Instrs {
			if ins["op"] == op {
				out = append(out, ins)
			}
		}
	}
	return out
}

func TestSlicesAreSupported(t *testing.T) {
	m := extractSlices(t, "Good")
	for _, p := range m.Procedures {
		if !p.Supported {
			t.Errorf("%s should be supported: %+v", p.Name, m.Diagnostics)
		}
	}
	// Growing is announced to bounded backends, and only growing.
	for name, want := range map[string]int{"Push": 1, "Join": 1, "Cut": 0, "SetB": 0, "Sum": 0} {
		if got := len(instrs(proc(m, name), "bound")); got != want {
			t.Errorf("%s: %d bound instructions, want %d", name, got, want)
		}
	}
	var codes []string
	for _, d := range m.Diagnostics {
		codes = append(codes, d.Code)
	}
	for _, want := range []string{"go.assumption.append", "go.assumption.returned-slice"} {
		if !slices.Contains(codes, want) {
			t.Errorf("no %s among %v", want, codes)
		}
	}
}

// Reading the slice and reading its element are different accesses.
func TestElementAccessesAreSeparateOperations(t *testing.T) {
	m := extractSlices(t, "Good", "First", "SetB")
	places := func(name, op string) (out []string) {
		for _, ins := range instrs(proc(m, name), op) {
			out = append(out, ins["place"].(ir.Obj)["place"].(string))
		}
		return out
	}
	if got := places("First", "load"); !slices.Equal(got, []string{"field", "elem", "elem"}) {
		t.Errorf("First loads %v", got)
	}
	if got := places("SetB", "store"); !slices.Equal(got, []string{"elem"}) {
		t.Errorf("SetB stores %v", got)
	}
	if n := len(instrs(proc(m, "SetB"), "panic_if")); n != 1 {
		t.Errorf("SetB: %d bounds checks", n)
	}
}

func TestUnsupportedSlicesAreExplicit(t *testing.T) {
	m := extractSlices(t, "Bad")
	for method, code := range map[string]string{
		"Nested":      "go.unsupported.access",
		"Errors":      "go.unsupported.access",
		"Cap":         "go.unsupported.call",
		"SliceField":  "go.unsupported.slice",
		"FromString":  "go.unsupported.string",
		"Convert":     "go.unsupported.convert",
		"CopyPartial": "go.unsupported.copy",
		"Param":       "go.unsupported.param",
		"Clear":       "go.unsupported.call",
		"Substring":   "go.unsupported.string",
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
	if !proc(m, "PartialField").Supported {
		t.Error("the modelled fields of a partial element can be used")
	}
}

func TestGrowSizesMatchAppend(t *testing.T) {
	ints := growSizes(types.Typ[types.Int])
	bytes := growSizes(types.Typ[types.Uint8])
	for n := 1; n <= 64; n++ {
		if got := cap(append([]int(nil), make([]int, n)...)); escape(got) != ints[n] {
			t.Errorf("int %d: append gives %d, table %d", n, got, ints[n])
		}
		if bytes[n] < n || ints[n] < n {
			t.Errorf("capacity below %d", n)
		}
	}
}

func escape(n int) int { return n }
