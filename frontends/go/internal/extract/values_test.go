package extract

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractValues(t *testing.T, typ string, methods ...string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/values", TypeName: typ, Methods: methods})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func count(p *ir.Procedure, op string) int {
	n := 0
	for _, o := range ops(p) {
		if strings.HasPrefix(o, op+" ") {
			n++
		}
	}
	return n
}

func TestStringsStructsAndErrorsAreSupported(t *testing.T) {
	m := extractValues(t, "Good")
	for _, p := range m.Procedures {
		if !p.Supported {
			t.Errorf("%s should be supported: %+v", p.Name, m.Diagnostics)
		}
	}
	for _, name := range []string{"Copy", "Set", "Row", "Is", "Same", "Wrap", "Full", "Keep", "Allows", "Local"} {
		if proc(m, name) == nil {
			t.Errorf("%s missing", name)
		}
	}
	if p := proc(extractValues(t, "Value", "Get"), "Get"); p == nil || !p.Supported {
		t.Error("a method with a value receiver should be supported")
	}
}

func TestBlankParametersGetFreeNames(t *testing.T) {
	p := proc(extractValues(t, "Good", "Blank"), "Blank")
	seen := map[string]bool{}
	for _, prm := range p.Params {
		if seen[prm.Name] {
			t.Errorf("parameter name %s used twice: %+v", prm.Name, p.Params)
		}
		seen[prm.Name] = true
	}
	if !seen["p0"] || len(seen) != 3 {
		t.Errorf("params: %+v", p.Params)
	}
}

func TestPromotedMethodsAreActions(t *testing.T) {
	m := extractValues(t, "Outer", "Inc", "Get")
	for name, want := range map[string]string{"Inc": "load (*Inner).Inc", "Get": "load Get"} {
		p := proc(m, name)
		if !p.Supported {
			t.Fatalf("%s should be supported: %+v", name, m.Diagnostics)
		}
		if got := ops(p); len(got) == 0 || got[0] != want {
			t.Errorf("%s: %v, want %q first", name, got, want)
		}
	}
}

// A struct copy is as many shared accesses as it has scalars.
func TestStructCopiesAreNotAtomic(t *testing.T) {
	m := extractValues(t, "Good")
	for name, want := range map[string][2]int{"Copy": {2, 0}, "Set": {0, 2}, "Row": {1, 0}, "Same": {4, 0}, "Local": {0, 0}} {
		p := proc(m, name)
		if l, s := count(p, "load"), count(p, "store"); l != want[0] || s != want[1] {
			t.Errorf("%s: %d loads and %d stores, want %v", name, l, s, want)
		}
	}
}

func TestWrappedErrorsKeepTheirChain(t *testing.T) {
	m := extractValues(t, "Good", "Full")
	b, _ := json.Marshal(proc(m, "Full"))
	for _, want := range []string{`"expr":"error_wrap"`, `"expr":"error_is"`, `"target":"ErrFull"`} {
		if !strings.Contains(string(b), want) {
			t.Errorf("no %s in %s", want, b)
		}
	}
	for _, e := range m.Errors {
		if strings.HasPrefix(e.ID, "fmt.Errorf@") && e.Message != nil {
			t.Errorf("the message depends on n, got %q", *e.Message)
		}
	}
}

func TestUnsupportedValuesAreExplicit(t *testing.T) {
	cases := map[string]string{
		"Concat":      "go.unsupported.string",
		"Len":         "go.unsupported.call",
		"Less":        "go.unsupported.string",
		"At":          "go.unsupported.",
		"InvalidText": "go.unsupported.operand",
		"CopyPartial": "go.unsupported.",
		"CopyBig":     "go.unsupported.copy",
		"SameError":   "go.unsupported.error-compare",
		"IsOther":     "go.unsupported.error-compare",
		"TwoWraps":    "go.unsupported.errorf",
		"UserString":  "go.unsupported.errorf",
		"Dynamic":     "go.unsupported.errorf",
	}
	m := extractValues(t, "Bad")
	for method, code := range cases {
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
		t.Error("the modelled fields of a partial struct can be used")
	}
}
