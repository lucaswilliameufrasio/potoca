// Package ir mirrors the Potoca IR (crates/potoca-ir) as JSON-serialisable Go
// values. The Rust crate is the source of truth; keep both in sync and bump
// ProtocolVersion on any shape change.
package ir

// ProtocolVersion must equal potoca_ir::PROTOCOL_VERSION.
const ProtocolVersion = 3

type Span struct {
	File   string `json:"file"`
	Line   int    `json:"line"`
	Column int    `json:"column"`
	// Call is the inlined call (Procedure.Calls) this location belongs to;
	// 0 is the procedure itself.
	Call int `json:"call,omitempty"`
}

// CallSite is one inlined call. Site.Call is the call it was made from.
type CallSite struct {
	ID       int    `json:"id"`
	Function string `json:"function"`
	Site     Span   `json:"site"`
	// Deferred calls run when the function that contains Site returns.
	Deferred bool `json:"deferred,omitempty"`
}

// Obj is a tagged JSON object (types, values, expressions, instructions).
type Obj = map[string]any

type Module struct {
	ProtocolVersion int          `json:"protocol_version"`
	Language        string       `json:"language"`
	Package         string       `json:"package"`
	PackageName     string       `json:"package_name"`
	PackageDir      string       `json:"package_dir"`
	SourceHash      string       `json:"source_hash"`
	State           StateType    `json:"state"`
	Procedures      []*Procedure `json:"procedures"`
	Constants       []Constant   `json:"constants"`
	Errors          []ErrorDecl  `json:"errors"`
	Diagnostics     []Diagnostic `json:"diagnostics"`
}

type StateType struct {
	Name   string  `json:"name"`
	Fields []Field `json:"fields"`
	Span   Span    `json:"span"`
}

type Field struct {
	Name      string `json:"name"`
	FieldKind string `json:"field_kind"`
	Ty        Obj    `json:"ty,omitempty"`
	Atomic    bool   `json:"atomic,omitempty"`
	Span      Span   `json:"span"`
}

type Constant struct {
	Name  string `json:"name"`
	Ty    Obj    `json:"ty"`
	Value Obj    `json:"value"`
	Span  Span   `json:"span"`
}

type ErrorDecl struct {
	ID      string  `json:"id"`
	Message *string `json:"message"`
	Span    Span    `json:"span"`
}

type Procedure struct {
	Name      string     `json:"name"`
	Params    []Param    `json:"params"`
	Results   []Obj      `json:"results"`
	Locals    []Local    `json:"locals"`
	Registers []Register `json:"registers"`
	Blocks    []*Block   `json:"blocks"`
	Span      Span       `json:"span"`
	Supported bool       `json:"supported"`
	// Calls lists the inlined calls, in translation order.
	Calls []CallSite `json:"calls,omitempty"`
	// DefersEffects is set when deferred calls do more than unlock a mutex:
	// Go runs them during a panic, the IR stops at the panic.
	DefersEffects bool `json:"defers_effects,omitempty"`
	// UnorderedReads are reads the language does not order relative to a call
	// in the same statement. The order matters only with several callers.
	UnorderedReads []UnorderedRead `json:"unordered_reads,omitempty"`
}

type UnorderedRead struct {
	Message string `json:"message"`
	Span    Span   `json:"span"`
}

type Param struct {
	Name string `json:"name"`
	Ty   Obj    `json:"ty"`
}

type Local struct {
	ID   string `json:"id"`
	Name string `json:"name"`
	Ty   Obj    `json:"ty"`
}

type Register struct {
	ID string `json:"id"`
	Ty Obj    `json:"ty"`
}

type Block struct {
	ID     int   `json:"id"`
	Instrs []Obj `json:"instrs"`
	Term   Obj   `json:"term"`
}

type Diagnostic struct {
	Code      string `json:"code"`
	Severity  string `json:"severity"`
	Message   string `json:"message"`
	Span      Span   `json:"span"`
	Procedure string `json:"procedure,omitempty"`
}

// Constructors for tagged objects.

func IntType(bits int, signed bool, name string) Obj {
	o := Obj{"kind": "int", "bits": bits, "signed": signed}
	if name != "" {
		o["name"] = name
	}
	return o
}

type StructField struct {
	Name string `json:"name"`
	Ty   Obj    `json:"ty"`
}

func StructType(name string, fields []StructField) Obj {
	return Obj{"kind": "struct", "name": name, "fields": fields}
}

func SliceType(elem Obj) Obj { return Obj{"kind": "slice", "elem": elem} }
func MapType(key, elem Obj) Obj {
	return Obj{"kind": "map", "key": key, "elem": elem}
}

// KeysType is a set of map keys, the state of an iteration.
func KeysType(key Obj) Obj { return Obj{"kind": "keys", "key": key} }

func StringType(name string) Obj {
	o := Obj{"kind": "string"}
	if name != "" {
		o["name"] = name
	}
	return o
}

// TimeType is time.Time and DurationType is time.Duration.
func TimeType() Obj     { return Obj{"kind": "time"} }
func DurationType() Obj { return Obj{"kind": "duration"} }

func BoolType() Obj  { return Obj{"kind": "bool"} }
func ErrorType() Obj { return Obj{"kind": "error"} }
func ArrayType(n int64, elem Obj) Obj {
	return Obj{"kind": "array", "len": n, "elem": elem}
}

func IntValue(v string) Obj { return Obj{"kind": "int", "value": v} }

// ZeroTime is the zero time.Time, in nanoseconds from 2000-01-01 (see
// potoca_ir::time).
func ZeroTime() Obj { return Obj{"kind": "time", "value": "-63082281600000000000"} }

// DurationValue takes nanoseconds.
func DurationValue(ns string) Obj { return Obj{"kind": "duration", "value": ns} }

func BoolValue(b bool) Obj                  { return Obj{"kind": "bool", "value": b} }
func StringValue(s string) Obj              { return Obj{"kind": "string", "value": s} }
func ArrayValue(items []Obj) Obj            { return Obj{"kind": "array", "value": items} }
func StructValue(fields map[string]Obj) Obj { return Obj{"kind": "struct", "value": fields} }
func NilError() Obj                         { return Obj{"kind": "error", "value": nil} }
func ErrorValue(id string) Obj              { return Obj{"kind": "error", "value": id} }

func Const(v, ty Obj) Obj      { return Obj{"expr": "const", "value": v, "ty": ty} }
func Reg(id string) Obj        { return Obj{"expr": "reg", "id": id} }
func ParamRef(name string) Obj { return Obj{"expr": "param", "name": name} }
func Binary(op string, ty, l, r Obj) Obj {
	return Obj{"expr": "binary", "op": op, "ty": ty, "lhs": l, "rhs": r}
}
func Unary(op string, ty, x Obj) Obj { return Obj{"expr": "unary", "op": op, "ty": ty, "operand": x} }
func Convert(to, x Obj) Obj          { return Obj{"expr": "convert", "to": to, "operand": x} }

// Reslice is x[low:high:max]; the bounds must have been checked.
func Reslice(x, low, high, max Obj) Obj {
	return Obj{"expr": "reslice", "operand": x, "low": low, "high": high, "max": max}
}

// GrowCap is the capacity append picks when need elements do not fit in cap.
func GrowCap(cap, need Obj, sizes []int) Obj {
	return Obj{"expr": "grow_cap", "cap": cap, "need": need, "sizes": sizes}
}

// ElemPlace is slice[index] followed by path.
func ElemPlace(slice, index Obj, path []Obj) Obj {
	o := Obj{"place": "elem", "slice": slice, "index": index}
	if len(path) > 0 {
		o["path"] = path
	}
	return o
}

// NilMap is the nil map as a value.
func NilMap() Obj { return Obj{"kind": "dict", "value": nil} }

// NilSlice is the nil slice as a value.
func NilSlice() Obj { return Obj{"kind": "list", "value": nil} }

func Project(x Obj, path []Obj) Obj { return Obj{"expr": "project", "operand": x, "path": path} }
func StructLit(ty Obj, fields []Obj) Obj {
	return Obj{"expr": "struct_lit", "ty": ty, "fields": fields}
}
func ArrayLit(elems []Obj) Obj { return Obj{"expr": "array_lit", "elems": elems} }
func ErrorWrap(id string, inner Obj) Obj {
	return Obj{"expr": "error_wrap", "id": id, "inner": inner}
}

// ErrorIs tests a chain for target, the id of a sentinel or nil.
func ErrorIs(x Obj, target any) Obj {
	return Obj{"expr": "error_is", "operand": x, "target": target}
}

func FieldStep(name string) Obj { return Obj{"step": "field", "name": name} }
func IndexStep(i Obj) Obj       { return Obj{"step": "index", "index": i} }

// PathPlace is the shortest form of field followed by path.
func PathPlace(field string, path []Obj) Obj {
	if len(path) == 0 {
		return FieldPlace(field)
	}
	if len(path) == 1 && path[0]["step"] == "index" {
		return IndexPlace(field, path[0]["index"].(Obj))
	}
	return Obj{"place": "path", "field": field, "path": path}
}

func FieldPlace(f string) Obj { return Obj{"place": "field", "field": f} }
func IndexPlace(f string, idx Obj) Obj {
	return Obj{"place": "index", "field": f, "index": idx}
}

func Instr(op string, span Span, kv ...any) Obj {
	o := Obj{"op": op, "span": span}
	for i := 0; i+1 < len(kv); i += 2 {
		o[kv[i].(string)] = kv[i+1]
	}
	return o
}

type Move struct {
	Dst   string `json:"dst"`
	Value Obj    `json:"value"`
}

type Target struct {
	Block int    `json:"block"`
	Moves []Move `json:"moves"`
}
