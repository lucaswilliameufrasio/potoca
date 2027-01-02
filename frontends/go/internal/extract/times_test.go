package extract

import (
	"strings"
	"testing"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

func extractTimes(t *testing.T) *ir.Module {
	t.Helper()
	m, err := Extract(Options{Dir: mustAbs(t, "."), Pattern: "./testdata/times", TypeName: "Box"})
	if err != nil {
		t.Fatal(err)
	}
	return m
}

func TestTimeIsSupported(t *testing.T) {
	m := extractTimes(t)
	for _, method := range []string{
		"Now", "Age", "Left", "Later", "Late", "Seconds", "SecondsLast",
		"Backoff", "Whole", "Double", "Same", "NewKey",
	} {
		if !proc(m, method).Supported {
			t.Errorf("%s must be supported", method)
			for _, d := range m.Diagnostics {
				if d.Procedure == method {
					t.Logf("  %s: %s", d.Code, d.Message)
				}
			}
		}
	}
}

// What the model cannot represent must be reported, never guessed.
func TestUnsupportedTimeIsExplicit(t *testing.T) {
	m := extractTimes(t)
	for method, code := range map[string]string{
		"Identity":        "go.unsupported.time",
		"KeyIdentity":     "go.unsupported.time",
		"Nanos":           "go.unsupported.time",
		"FromInt":         "go.unsupported.time",
		"Square":          "go.unsupported.time",
		"BothConverted":   "go.unsupported.time",
		"Ratio":           "go.unsupported.time",
		"Remainder":       "go.unsupported.time",
		"RatioAsDuration": "go.unsupported.time",
		"Floats":          "go.unsupported",
		"Truncate":        "go.unsupported.call",
		"Format":          "go.unsupported.call",
		"Unix":            "go.unsupported.call",
		"FromUnix":        "go.unsupported.call",
		"Date":            "go.unsupported.call",
		"Keyed":           "go.unsupported.access",
		"KeyedD":          "go.unsupported.access",
		"Pointer":         "go.unsupported.",
		"Sleep":           "go.unsupported.call",
		"Shift":           "go.unsupported.",
		"Method":          "go.unsupported.",
	} {
		if proc(m, method).Supported {
			t.Errorf("%s must not be marked supported", method)
		}
		found := false
		var got []string
		for _, d := range m.Diagnostics {
			if d.Procedure == method {
				got = append(got, d.Code+": "+d.Message)
				found = found || strings.HasPrefix(d.Code, code) && d.Span.Line > 0
			}
		}
		if !found {
			t.Errorf("%s: no %s diagnostic with a location: %v", method, code, got)
		}
	}
}
