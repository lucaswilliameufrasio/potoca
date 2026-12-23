package extract

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractOdd(t *testing.T, typ string) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/odd", TypeName: typ})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func hasOp(p *ir.Procedure, op string) bool {
	for _, b := range p.Blocks {
		for _, ins := range b.Instrs {
			if ins["op"] == op {
				return true
			}
		}
	}
	return false
}

func TestAliasesAreTheTypesTheyName(t *testing.T) {
	m := extractOdd(t, "Aliases")
	kinds := map[string]string{"N": "data", "mu": "mutex", "rw": "rw_mutex", "wg": "wait_group", "K": "data", "Flag": "data"}
	for _, f := range m.State.Fields {
		if f.FieldKind != kinds[f.Name] || f.Atomic != (f.Name == "N") {
			t.Errorf("%s: %+v", f.Name, f)
		}
		delete(kinds, f.Name)
	}
	if len(kinds) > 0 {
		t.Errorf("missing fields: %v", kinds)
	}
	for _, name := range []string{"Check", "Read"} {
		if !proc(m, name).Supported {
			t.Errorf("%s: %+v", name, m.Diagnostics)
		}
	}
	if !hasOp(proc(m, "Read"), "lock_shared") {
		t.Error("Read takes the reader lock")
	}
}

func TestRecursiveTypesAreNotModelled(t *testing.T) {
	m := extractOdd(t, "Trees")
	for name, supported := range map[string]bool{
		"Set": true, "Inside": true,
		"Touch": false, "Grow": false, "Lookup": false, "Copy": false, "Arg": false,
	} {
		if proc(m, name).Supported != supported {
			t.Errorf("%s: supported = %v", name, !supported)
		}
	}
	notes := 0
	for _, d := range m.Diagnostics {
		if d.Code == "go.unmodelled.field" && strings.Contains(d.Message, "is recursive") {
			notes++
		}
	}
	if !slices.ContainsFunc(m.Diagnostics, func(d ir.Diagnostic) bool { return strings.Contains(d.Message, "elements") }) {
		t.Error("Huge is not modelled")
	}
	if notes != 5 {
		t.Errorf("%d notes: %+v", notes, m.Diagnostics)
	}
}

func TestPanicsOfAddressesAreNotLost(t *testing.T) {
	m := extractOdd(t, "Bounds")
	array := proc(m, "Array")
	if !array.Supported || !hasOp(array, "panic_if") {
		t.Errorf("Array must check the index: %+v", m.Diagnostics)
	}
	for _, name := range []string{"Slice", "NilField", "NilElem", "Pointer", "MapParam", "RangeParam", "SliceParam"} {
		if proc(m, name).Supported {
			t.Errorf("%s can panic in a way that is not modelled", name)
		}
	}
}

func TestInvalidFormatsHaveNoKnownMessage(t *testing.T) {
	var unknown int
	for _, e := range extractOdd(t, "Wraps").Errors {
		switch {
		case e.Message == nil:
			unknown++
		case *e.Message != "base" && *e.Message != "%w x%":
			t.Errorf("%s: %q", e.ID, *e.Message)
		}
	}
	if unknown != 1 {
		t.Errorf("%d unknown messages", unknown)
	}
}

func TestSourceHashCoversEveryInput(t *testing.T) {
	dir := t.TempDir()
	write := func(name, text string) {
		t.Helper()
		path := filepath.Join(dir, name)
		if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	hash := func() string {
		t.Helper()
		m, err := Extract(Options{Dir: filepath.Join(dir, "main"), Pattern: ".", TypeName: "S"})
		if err != nil {
			t.Fatal(err)
		}
		return m.SourceHash
	}
	mod := "module example.com/main\n\ngo 1.24\n\nrequire example.com/other v0.0.0\n\nreplace example.com/other => ../other\n"
	write("main/go.mod", mod)
	write("main/s.go", "package main\n\nimport \"example.com/other\"\n\ntype S struct{ N int }\n\nfunc (s *S) Set() { s.N = other.Max }\n")
	write("other/go.mod", "module example.com/other\n\ngo 1.24\n")
	write("other/o.go", "package other\n\nconst Max = 1\n")
	first := hash()
	if hash() != first {
		t.Error("the hash is not stable")
	}
	write("other/o.go", "package other\n\nconst Max = 2\n")
	second := hash()
	if second == first {
		t.Error("a constant of another module changed")
	}
	write("main/go.mod", strings.Replace(mod, "go 1.24", "go 1.25", 1))
	if hash() == second {
		t.Error("the language version changed")
	}
}
