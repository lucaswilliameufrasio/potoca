// Package extract translates the methods of a Go struct type into the Potoca IR
// using the official go/packages, go/types and go/ssa tooling.
//
// The supported subset is documented in docs/go-subset.md. Every SSA
// instruction is either translated or reported as an `unsupported` diagnostic
// that marks its procedure as not verifiable: nothing is skipped silently.
package extract

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"go/constant"
	"go/token"
	"go/types"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"sort"
	"strings"
	"unicode/utf8"

	"golang.org/x/tools/go/packages"
	"golang.org/x/tools/go/ssa"
	"golang.org/x/tools/go/ssa/ssautil"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

type Options struct {
	// Dir is the module (or workspace) directory the pattern is resolved in.
	Dir string
	// Pattern selects exactly one package, e.g. ./internal/reservation.
	Pattern string
	// TypeName is the struct type whose pointer methods are extracted.
	TypeName string
	// Methods to translate. Empty means every pointer-receiver method.
	Methods []string
	// Overlay maps absolute file paths to replacement contents (mutation testing).
	Overlay map[string][]byte
}

// Program is the target package plus every other package of the main
// module(s) it depends on, type-checked from source and in SSA form.
type Program struct {
	Target *packages.Package
	SSA    *ssa.Package
	// Deps are the other main-module packages, sorted by path.
	Deps []*packages.Package
	// Inputs are other files the model depends on: those that describe the
	// main modules, and the sources of packages of other modules.
	Inputs []string
}

// Load type-checks the package and builds its SSA form.
func Load(opts Options) (*Program, error) {
	cfg := &packages.Config{
		Mode:    packages.NeedName | packages.NeedImports | packages.NeedDeps | packages.NeedModule | packages.NeedFiles,
		Dir:     opts.Dir,
		Tests:   false,
		Overlay: opts.Overlay,
	}
	roots, err := packages.Load(cfg, opts.Pattern)
	if err != nil {
		return nil, fmt.Errorf("loading %s: %w", opts.Pattern, err)
	}
	if len(roots) != 1 {
		return nil, fmt.Errorf("pattern %q matched %d packages; a contract target must name exactly one", opts.Pattern, len(roots))
	}
	// Only main-module packages are loaded from source. Everything else is
	// type-checked from export data and never inlined.
	patterns := []string{opts.Pattern}
	inputs := map[string]bool{}
	packages.Visit(roots, nil, func(p *packages.Package) {
		switch {
		case p.Module == nil: // the standard library comes with the toolchain
			return
		case !p.Module.Main:
			for _, f := range p.GoFiles {
				inputs[f] = true
			}
		case p != roots[0]:
			patterns = append(patterns, p.PkgPath)
		}
		if mod := p.Module.GoMod; p.Module.Main && mod != "" {
			inputs[mod] = true
			if sum := strings.TrimSuffix(mod, ".mod") + ".sum"; isFile(sum) {
				inputs[sum] = true
			}
		}
	})
	sort.Strings(patterns[1:])

	cfg.Mode = packages.NeedName | packages.NeedFiles | packages.NeedCompiledGoFiles |
		packages.NeedImports | packages.NeedTypes | packages.NeedTypesSizes |
		packages.NeedSyntax | packages.NeedTypesInfo
	pkgs, err := packages.Load(cfg, patterns...)
	if err != nil {
		return nil, fmt.Errorf("loading %s: %w", opts.Pattern, err)
	}
	var msgs []string
	packages.Visit(pkgs, nil, func(p *packages.Package) {
		for _, e := range p.Errors {
			msgs = append(msgs, e.Error())
		}
	})
	if len(msgs) > 0 {
		return nil, fmt.Errorf("package %s does not type-check:\n  %s", opts.Pattern, strings.Join(msgs, "\n  "))
	}
	sort.Slice(pkgs, func(i, j int) bool { return pkgs[i].PkgPath < pkgs[j].PkgPath })
	prog, spkgs := ssautil.Packages(pkgs, ssa.InstantiateGenerics)
	prog.Build()
	out := &Program{Inputs: slices.Sorted(maps.Keys(inputs))}
	for i, p := range pkgs {
		if spkgs[i] == nil {
			return nil, fmt.Errorf("no SSA package built for %s", p.PkgPath)
		}
		if p.PkgPath == roots[0].PkgPath {
			out.Target, out.SSA = p, spkgs[i]
		} else {
			out.Deps = append(out.Deps, p)
		}
	}
	if out.Target == nil {
		return nil, fmt.Errorf("package %s was not loaded", roots[0].PkgPath)
	}
	return out, nil
}

func isFile(name string) bool {
	st, err := os.Stat(name)
	return err == nil && st.Mode().IsRegular()
}

// Extract produces the IR module for opts.TypeName.
func Extract(opts Options) (*ir.Module, error) {
	prog, err := Load(opts)
	if err != nil {
		return nil, err
	}
	x := newExtractor(opts, prog)
	return x.run()
}

func newExtractor(opts Options, prog *Program) *extractor {
	return &extractor{
		opts:      opts,
		prog:      prog,
		pkg:       prog.Target,
		spkg:      prog.SSA,
		fset:      prog.Target.Fset,
		sentinels: map[*ssa.Global]sentinel{},
		assumed:   map[string]bool{}, errorIDs: map[string]bool{},
		inlined: map[*ssa.Function]bool{},
		cyclic:  map[*types.Named]bool{},
	}
}

// Inlined returns the source functions, other than the methods themselves,
// whose bodies the model of opts.Methods contains.
func Inlined(opts Options, prog *Program) ([]*ssa.Function, error) {
	x := newExtractor(opts, prog)
	if _, err := x.run(); err != nil {
		return nil, err
	}
	var out []*ssa.Function
	for fn := range x.inlined {
		out = append(out, fn)
	}
	sort.Slice(out, func(i, j int) bool { return out[i].Pos() < out[j].Pos() })
	return out, nil
}

type extractor struct {
	// pending are reads whose order may matter with several callers.
	pending []pendingRead
	opts    Options
	prog    *Program
	pkg     *packages.Package
	spkg    *ssa.Package
	fset    *token.FileSet
	mod     *ir.Module
	named   *types.Named
	structT *types.Struct
	fields  map[string]fieldInfo
	// sentinels are the error variables initialised once with errors.New.
	sentinels map[*ssa.Global]sentinel
	// errorIDs are the ids already declared in mod.Errors.
	errorIDs map[string]bool
	assumed  map[string]bool
	// inlined collects every function whose body was copied into an action.
	inlined map[*ssa.Function]bool
	// cyclic remembers which types are recursive.
	cyclic map[*types.Named]bool
}

type sentinel struct {
	id      string
	message string
}

type fieldInfo struct {
	name   string
	mutex  bool
	rw     bool // the mutex is a sync.RWMutex
	group  bool // a sync.WaitGroup
	atomic bool // of a sync/atomic type; ty is what it holds
	ty     ir.Obj
	goType types.Type
	reason string // non-empty when the field's type is not modelled
}

func (x *extractor) span(pos token.Pos) ir.Span {
	if !pos.IsValid() {
		return ir.Span{}
	}
	p := x.fset.Position(pos)
	file := p.Filename
	if rel, err := filepath.Rel(x.opts.Dir, file); err == nil && !strings.HasPrefix(rel, "..") {
		file = filepath.ToSlash(rel)
	}
	return ir.Span{File: file, Line: p.Line, Column: p.Column}
}

func (x *extractor) diag(code, severity, msg string, span ir.Span, proc string) {
	x.mod.Diagnostics = append(x.mod.Diagnostics, ir.Diagnostic{
		Code: code, Severity: severity, Message: msg, Span: span, Procedure: proc,
	})
}

func (x *extractor) run() (*ir.Module, error) {
	obj := x.pkg.Types.Scope().Lookup(x.opts.TypeName)
	tn, ok := obj.(*types.TypeName)
	if !ok {
		return nil, fmt.Errorf("type %s not found in package %s", x.opts.TypeName, x.pkg.PkgPath)
	}
	named, ok := tn.Type().(*types.Named)
	if !ok {
		return nil, fmt.Errorf("%s is not a named type", x.opts.TypeName)
	}
	st, ok := named.Underlying().(*types.Struct)
	if !ok {
		return nil, fmt.Errorf("%s is not a struct type", x.opts.TypeName)
	}
	if named.TypeParams().Len() > 0 {
		return nil, fmt.Errorf("%s is generic; generic types are not supported yet", x.opts.TypeName)
	}
	x.named, x.structT = named, st
	hash, err := sourceHash(x.prog, x.opts.Overlay)
	if err != nil {
		return nil, err
	}
	x.mod = &ir.Module{
		ProtocolVersion: ir.ProtocolVersion,
		Language:        "go",
		Package:         x.pkg.PkgPath,
		PackageName:     x.pkg.Name,
		PackageDir:      x.packageDir(),
		SourceHash:      hash,
		State:           ir.StateType{Name: tn.Name(), Span: x.span(tn.Pos())},
		Procedures:      []*ir.Procedure{},
		Constants:       []ir.Constant{},
		Errors:          []ir.ErrorDecl{},
		Diagnostics:     []ir.Diagnostic{},
	}
	x.collectFields()
	x.collectConstants()
	x.collectSentinels()

	methods := x.opts.Methods
	ptr := types.NewPointer(named)
	mset := x.spkg.Prog.MethodSets.MethodSet(ptr)
	if len(methods) == 0 {
		for i := 0; i < mset.Len(); i++ {
			methods = append(methods, mset.At(i).Obj().Name())
		}
		sort.Strings(methods)
	}
	for _, name := range methods {
		sel := mset.Lookup(x.pkg.Types, name)
		if sel == nil {
			return nil, fmt.Errorf("method %s not found on *%s", name, x.opts.TypeName)
		}
		fn := x.spkg.Prog.MethodValue(sel)
		x.mod.Procedures = append(x.mod.Procedures, x.translate(name, sel.Obj().(*types.Func), fn))
	}
	x.settlePending()
	return x.mod, nil
}

func (x *extractor) packageDir() string {
	if len(x.pkg.GoFiles) == 0 {
		return ""
	}
	dir := filepath.Dir(x.pkg.GoFiles[0])
	if rel, err := filepath.Rel(x.opts.Dir, dir); err == nil {
		return filepath.ToSlash(rel)
	}
	return dir
}

// sourceHash covers every file that can influence the model, except those of
// the toolchain: packages of the main module, the modules they depend on (for
// constants and types) and go.mod, whose go directive changes semantics.
func sourceHash(prog *Program, overlay map[string][]byte) (string, error) {
	h := sha256.New()
	add := func(files []string) error {
		files = slices.Sorted(slices.Values(files))
		for _, f := range files {
			data, ok := overlay[f]
			if !ok {
				var err error
				data, err = os.ReadFile(f)
				if err != nil {
					return err
				}
			}
			fmt.Fprintf(h, "%s\x00%d\x00", filepath.Base(f), len(data))
			h.Write(data)
		}
		return nil
	}
	if err := add(prog.Target.CompiledGoFiles); err != nil {
		return "", err
	}
	for _, d := range prog.Deps {
		fmt.Fprintf(h, "package %s\x00", d.PkgPath)
		if err := add(d.CompiledGoFiles); err != nil {
			return "", err
		}
	}
	fmt.Fprint(h, "inputs\x00")
	if err := add(prog.Inputs); err != nil {
		return "", err
	}
	return "sha256:" + hex.EncodeToString(h.Sum(nil)), nil
}

// syncType returns the name of a type of package sync, like "Mutex".
func syncType(t types.Type) string {
	if n, ok := types.Unalias(t).(*types.Named); ok && n.Obj().Pkg() != nil && n.Obj().Pkg().Path() == "sync" {
		return n.Obj().Name()
	}
	return ""
}

func isMutex(t types.Type) bool { return syncType(t) == "Mutex" }

var errorType = types.Universe.Lookup("error").Type()

// mapType returns the IR type for t, or a reason it is not modelled.
func (x *extractor) mapType(t types.Type) (ir.Obj, string) {
	if types.Identical(t, errorType) {
		return ir.ErrorType(), ""
	}
	t = types.Unalias(t)
	switch timeType(t) {
	case "Time":
		return ir.TimeType(), ""
	case "Duration":
		return ir.DurationType(), ""
	}
	name := ""
	if n, ok := t.(*types.Named); ok {
		if x.recursive(n) {
			return nil, fmt.Sprintf("type %s is recursive", t)
		}
		if n.Obj().Pkg() == x.pkg.Types {
			name = n.Obj().Name()
		} else if n.Obj().Pkg() != nil {
			name = n.Obj().Pkg().Name() + "." + n.Obj().Name()
		}
	}
	switch u := t.Underlying().(type) {
	case *types.Basic:
		info := u.Info()
		if info&types.IsUntyped != 0 {
			// Untyped constants take Go's default type (int or bool).
			switch {
			case info&types.IsInteger != 0:
				return x.mapType(types.Typ[types.Int])
			case info&types.IsBoolean != 0:
				return ir.BoolType(), ""
			case info&types.IsString != 0:
				return ir.StringType(""), ""
			default:
				return nil, fmt.Sprintf("untyped constant of kind %s is not supported", t)
			}
		}
		switch {
		case info&types.IsInteger != 0:
			bits := int(x.pkg.TypesSizes.Sizeof(t) * 8)
			return ir.IntType(bits, info&types.IsUnsigned == 0, name), ""
		case info&types.IsBoolean != 0:
			return ir.BoolType(), ""
		case info&types.IsString != 0:
			return ir.StringType(name), ""
		default:
			return nil, unmodelled(t)
		}
	case *types.Array:
		elem, reason := x.mapType(u.Elem())
		if reason != "" {
			return nil, reason
		}
		if elem["kind"] == "error" {
			return nil, fmt.Sprintf("type %s is not supported (errors inside arrays are not)", t)
		}
		if hasRef(elem) {
			return nil, fmt.Sprintf("type %s is not supported (slices and maps inside arrays are not)", t)
		}
		if u.Len() > 0 && cells(elem) > maxArrayCells/u.Len() {
			return nil, fmt.Sprintf("type %s is not supported (more than %d elements)", t, maxArrayCells)
		}
		return ir.ArrayType(u.Len(), elem), ""
	case *types.Slice:
		return x.sliceType(t, u.Elem())
	case *types.Map:
		return x.mapMapType(t, u)
	case *types.Struct:
		if n, ok := t.(*types.Named); ok && !x.inMainModule(n.Obj().Pkg()) {
			return nil, fmt.Sprintf("type %s is declared outside the main module", t)
		}
		return x.structType(name, u), ""
	default:
		return nil, unmodelled(t)
	}
}

// maxArrayCells bounds the scalars in an array: models hold all of them.
const maxArrayCells = 1 << 16

// cells counts the scalars in a value.
func cells(ty ir.Obj) int64 {
	switch ty["kind"] {
	case "array":
		return max(1, ty["len"].(int64)*cells(ty["elem"].(ir.Obj)))
	case "struct":
		n := int64(1)
		for _, f := range ty["fields"].([]ir.StructField) {
			n += cells(f.Ty)
		}
		return n
	}
	return 1
}

// recursive reports whether values of a type can hold others of that type,
// through the types that are modelled.
func (x *extractor) recursive(n *types.Named) bool {
	if known, ok := x.cyclic[n]; ok {
		return known
	}
	seen := map[types.Type]bool{}
	var holds func(t types.Type) bool
	holds = func(t types.Type) bool {
		t = types.Unalias(t)
		if m, ok := t.(*types.Named); ok {
			if len(seen) > 0 && types.Identical(m, n) {
				return true
			}
			if seen[m] {
				return false
			}
			seen[m] = true
		}
		switch u := t.Underlying().(type) {
		case *types.Array:
			return holds(u.Elem())
		case *types.Slice:
			return holds(u.Elem())
		case *types.Map:
			return holds(u.Elem())
		case *types.Struct:
			for f := range u.Fields() {
				if holds(f.Type()) {
					return true
				}
			}
		}
		return false
	}
	x.cyclic[n] = holds(n)
	return x.cyclic[n]
}

func unmodelled(t types.Type) string {
	return fmt.Sprintf("type %s is not supported (only integers, bool, string, error, time.Time, time.Duration, and structs, arrays, slices and maps of them)", t)
}

func (x *extractor) collectFields() {
	x.fields = map[string]fieldInfo{}
	x.mod.State.Fields = []ir.Field{}
	for i := 0; i < x.structT.NumFields(); i++ {
		f := x.structT.Field(i)
		sp := x.span(f.Pos())
		if f.Name() == "_" {
			continue // no code can read it
		}
		if syncType(f.Type()) == "WaitGroup" {
			x.fields[f.Name()] = fieldInfo{name: f.Name(), group: true}
			x.mod.State.Fields = append(x.mod.State.Fields, ir.Field{Name: f.Name(), FieldKind: "wait_group", Span: sp})
			continue
		}
		if syncType(f.Type()) == "RWMutex" {
			x.fields[f.Name()] = fieldInfo{name: f.Name(), mutex: true, rw: true}
			x.mod.State.Fields = append(x.mod.State.Fields, ir.Field{Name: f.Name(), FieldKind: "rw_mutex", Span: sp})
			continue
		}
		if elem := atomicElem(f.Type()); elem != nil {
			ty, _ := x.mapType(elem)
			x.fields[f.Name()] = fieldInfo{name: f.Name(), ty: ty, goType: elem, atomic: true}
			x.mod.State.Fields = append(x.mod.State.Fields, ir.Field{Name: f.Name(), FieldKind: "data", Ty: ty, Atomic: true, Span: sp})
			continue
		}
		if isMutex(f.Type()) {
			x.fields[f.Name()] = fieldInfo{name: f.Name(), mutex: true}
			x.mod.State.Fields = append(x.mod.State.Fields, ir.Field{Name: f.Name(), FieldKind: "mutex", Span: sp})
			continue
		}
		ty, reason := x.mapType(f.Type())
		if reason != "" {
			x.fields[f.Name()] = fieldInfo{name: f.Name(), reason: reason}
			x.diag("go.unmodelled.field", "note",
				fmt.Sprintf("field %s is not modelled: %s; any action that touches it is unsupported", f.Name(), reason), sp, "")
			continue
		}
		if r := x.incomplete(f.Type()); r != "" {
			x.diag("go.unmodelled.field", "note",
				fmt.Sprintf("%s: %s; any action that touches that part, or copies the whole value, is unsupported", f.Name(), r), sp, "")
		}
		x.fields[f.Name()] = fieldInfo{name: f.Name(), ty: ty, goType: f.Type()}
		x.mod.State.Fields = append(x.mod.State.Fields, ir.Field{Name: f.Name(), FieldKind: "data", Ty: ty, Span: sp})
	}
}

func (x *extractor) collectConstants() {
	scope := x.pkg.Types.Scope()
	for _, name := range scope.Names() {
		c, ok := scope.Lookup(name).(*types.Const)
		if !ok {
			continue
		}
		ty, reason := x.mapType(c.Type())
		if reason != "" || ty["kind"] == "array" || ty["kind"] == "error" {
			continue
		}
		var v ir.Obj
		switch c.Val().Kind() {
		case constant.Int:
			v = ir.IntValue(c.Val().ExactString())
			if ty["kind"] == "duration" {
				v = ir.DurationValue(c.Val().ExactString())
			}
		case constant.Bool:
			v = ir.BoolValue(constant.BoolVal(c.Val()))
		case constant.String:
			if s := constant.StringVal(c.Val()); utf8.ValidString(s) {
				v = ir.StringValue(s)
			} else {
				continue
			}
		default:
			continue
		}
		x.mod.Constants = append(x.mod.Constants, ir.Constant{Name: name, Ty: ty, Value: v, Span: x.span(c.Pos())})
	}
}

// collectSentinels finds package-level error variables that are assigned
// exactly once in the loaded packages, in their own package initializer, from
// errors.New(<constant>), and whose address is never taken.
func (x *extractor) collectSentinels() {
	pkgs := []*ssa.Package{x.spkg}
	for _, d := range x.prog.Deps {
		if p := x.spkg.Prog.Package(d.Types); p != nil {
			pkgs = append(pkgs, p)
		}
	}
	stores := map[*ssa.Global][]*ssa.Store{}
	inInit := map[*ssa.Store]bool{}
	addressTaken := map[*ssa.Global]bool{}
	for _, pkg := range pkgs {
		for fn := range allFunctions(pkg) {
			for _, b := range fn.Blocks {
				for _, ins := range b.Instrs {
					if s, ok := ins.(*ssa.Store); ok {
						if g, ok := s.Addr.(*ssa.Global); ok {
							stores[g] = append(stores[g], s)
							inInit[s] = g.Pkg == pkg && fn.Name() == "init" && fn.Parent() == nil
						}
					}
					if _, load := ins.(*ssa.UnOp); load {
						continue
					}
					for _, op := range ins.Operands(nil) {
						if g, ok := (*op).(*ssa.Global); ok {
							if s, ok := ins.(*ssa.Store); !ok || s.Val == g {
								addressTaken[g] = true
							}
						}
					}
				}
			}
		}
	}
	taken := map[string]bool{}
	for _, pkg := range pkgs {
		var names []string
		for name := range pkg.Members {
			names = append(names, name)
		}
		sort.Strings(names)
		for _, name := range names {
			g, ok := pkg.Members[name].(*ssa.Global)
			if !ok {
				continue
			}
			elem := g.Type().(*types.Pointer).Elem()
			if !types.Identical(elem, errorType) {
				continue
			}
			ss := stores[g]
			if len(ss) != 1 || !inInit[ss[0]] || addressTaken[g] {
				continue
			}
			call, ok := ss[0].Val.(*ssa.Call)
			if !ok {
				continue
			}
			msg, ok := errorsNewMessage(&call.Call)
			if !ok {
				continue
			}
			id := g.Name()
			if pkg != x.spkg {
				id = pkg.Pkg.Name() + "." + g.Name()
				if taken[id] {
					id = pkg.Pkg.Path() + "." + g.Name()
				}
			}
			taken[id] = true
			x.sentinels[g] = sentinel{id: id, message: msg}
			if pkg == x.spkg {
				x.useSentinel(g)
			}
		}
	}
}

// useSentinel declares the error in the module (once) and returns its id.
// Sentinels of the target package are always declared, those of other
// packages only when an action can return them.
func (x *extractor) useSentinel(g *ssa.Global) (string, bool) {
	s, ok := x.sentinels[g]
	if !ok {
		return "", false
	}
	if !x.errorIDs[s.id] {
		x.errorIDs[s.id] = true
		m := s.message
		x.mod.Errors = append(x.mod.Errors, ir.ErrorDecl{ID: s.id, Message: &m, Span: x.span(g.Pos())})
		if g.Object() != nil && g.Object().Exported() {
			x.diag("go.assumption.sentinel", "note",
				fmt.Sprintf("assumes exported error variable %s is never reassigned by other packages", s.id), x.span(g.Pos()), "")
		}
	}
	return s.id, true
}

func allFunctions(p *ssa.Package) map[*ssa.Function]bool {
	out := map[*ssa.Function]bool{}
	var add func(f *ssa.Function)
	add = func(f *ssa.Function) {
		if f == nil || out[f] {
			return
		}
		out[f] = true
		for _, an := range f.AnonFuncs {
			add(an)
		}
	}
	for _, mem := range p.Members {
		switch m := mem.(type) {
		case *ssa.Function:
			add(m)
		case *ssa.Type:
			ms := p.Prog.MethodSets.MethodSet(types.NewPointer(m.Type()))
			for i := 0; i < ms.Len(); i++ {
				add(p.Prog.MethodValue(ms.At(i)))
			}
		}
	}
	return out
}

func errorsNewMessage(call *ssa.CallCommon) (string, bool) {
	callee := call.StaticCallee()
	if callee == nil || callee.String() != "errors.New" || len(call.Args) != 1 {
		return "", false
	}
	c, ok := call.Args[0].(*ssa.Const)
	if !ok || c.Value == nil || c.Value.Kind() != constant.String {
		return "", false
	}
	return constant.StringVal(c.Value), true
}

// isTarget reports whether t is the target named type.
func (x *extractor) isTarget(t types.Type) bool {
	return types.Identical(t, x.named)
}
