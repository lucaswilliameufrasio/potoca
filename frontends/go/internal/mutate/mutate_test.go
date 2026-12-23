package mutate

import (
	"os"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/extract"
)

func TestMutantsApplyToTheirSource(t *testing.T) {
	ms, err := List(extract.Options{Dir: ".", Pattern: "../extract/testdata/sample", TypeName: "Counter", Methods: []string{"Inc"}})
	if err != nil {
		t.Fatal(err)
	}
	if len(ms) == 0 {
		t.Fatal("no mutants")
	}
	ops := map[string]bool{}
	ids := map[string]bool{}
	for _, m := range ms {
		ops[m.Operator] = true
		if ids[m.ID] {
			t.Errorf("duplicate id %s", m.ID)
		}
		ids[m.ID] = true
		if m.Method != "Inc" {
			t.Errorf("mutant outside the requested method: %+v", m)
		}
		src, err := os.ReadFile(m.File)
		if err != nil {
			t.Fatal(err)
		}
		if string(src[m.Start:m.End]) != m.Original {
			t.Errorf("offsets do not match original text: %+v", m)
		}
	}
	for _, op := range []string{"swap-operator", "delete-field-write", "disable-branch"} {
		if !ops[op] {
			t.Errorf("operator %s produced no mutant (got %v)", op, ops)
		}
	}
}

func TestInlinedFunctionsAreMutated(t *testing.T) {
	ms, err := List(extract.Options{Dir: ".", Pattern: "../extract/testdata/calls", TypeName: "S", Methods: []string{"Nested"}})
	if err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for _, m := range ms {
		seen[m.Method] = true
	}
	// Check and Max live in another package; get is not reachable from Nested.
	if !seen["Check"] || !seen["Max"] || seen["get"] {
		t.Errorf("mutated functions: %v", seen)
	}
}
