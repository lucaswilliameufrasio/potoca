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
	"os"
	"path/filepath"
	"sort"
	"strings"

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

// Load type-checks the package and builds its SSA form.
func Load(opts Options) (*packages.Package, *ssa.Package, error) {
	cfg := &packages.Config{
		Mode: packages.NeedName | packages.NeedFiles | packages.NeedCompiledGoFiles |
			packages.NeedImports | packages.NeedTypes | packages.NeedTypesSizes |
			packages.NeedSyntax | packages.NeedTypesInfo,
		Dir:     opts.Dir,
		Tests:   false,
		Overlay: opts.Overlay,
	}
	pkgs, err := packages.Load(cfg, opts.Pattern)
	if err != nil {
		return nil, nil, fmt.Errorf("loading %s: %w", opts.Pattern, err)
	}
	if len(pkgs) != 1 {
		return nil, nil, fmt.Errorf("pattern %q matched %d packages; a contract target must name exactly one", opts.Pattern, len(pkgs))
	}
	var msgs []string
	packages.Visit(pkgs, nil, func(p *packages.Package) {
		for _, e := range p.Errors {
			msgs = append(msgs, e.Error())
		}
	})
	if len(msgs) > 0 {
		return nil, nil, fmt.Errorf("package %s does not type-check:\n  %s", opts.Pattern, strings.Join(msgs, "\n  "))
	}
	prog, spkgs := ssautil.Packages(pkgs, ssa.BuilderMode(0))
	prog.Build()
	if spkgs[0] == nil {
		return nil, nil, fmt.Errorf("no SSA package built for %s", opts.Pattern)
	}
	return pkgs[0], spkgs[0], nil
}

// Extract produces the IR module for opts.TypeName.
func Extract(opts Options) (*ir.Module, error) {
	pkg, spkg, err := Load(opts)
	if err != nil {
		return nil, err
	}
	x := &extractor{
		opts:      opts,
		pkg:       pkg,
		spkg:      spkg,
		fset:      pkg.Fset,
		sentinels: map[*ssa.Global]string{},
		errorIDs:  map[string]bool{},
	}
	return x.run()
}

type extractor struct {
	opts      Options
	pkg       *packages.Package
	spkg      *ssa.Package
	fset      *token.FileSet
	mod       *ir.Module
	named     *types.Named
	structT   *types.Struct
	fields    map[string]fieldInfo
	sentinels map[*ssa.Global]string
	errorIDs  map[string]bool
}

type fieldInfo struct {
	name   string
	mutex  bool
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
	hash, err := sourceHash(x.pkg, x.opts.Overlay)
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

func sourceHash(pkg *packages.Package, overlay map[string][]byte) (string, error) {
	files := append([]string(nil), pkg.CompiledGoFiles...)
	sort.Strings(files)
	h := sha256.New()
	for _, f := range files {
		data, ok := overlay[f]
		if !ok {
			var err error
			data, err = os.ReadFile(f)
			if err != nil {
				return "", err
			}
		}
		fmt.Fprintf(h, "%s\x00%d\x00", filepath.Base(f), len(data))
		h.Write(data)
	}
	return "sha256:" + hex.EncodeToString(h.Sum(nil)), nil
}

func isMutex(t types.Type) bool {
	n, ok := t.(*types.Named)
	return ok && n.Obj().Pkg() != nil && n.Obj().Pkg().Path() == "sync" && n.Obj().Name() == "Mutex"
}

var errorType = types.Universe.Lookup("error").Type()

// mapType returns the IR type for t, or a reason it is not modelled.
func (x *extractor) mapType(t types.Type) (ir.Obj, string) {
	if types.Identical(t, errorType) {
		return ir.ErrorType(), ""
	}
	name := ""
	if n, ok := t.(*types.Named); ok {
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
		default:
			return nil, fmt.Sprintf("type %s is not supported (only integers, bool, error and arrays of them)", t)
		}
	case *types.Array:
		elem, reason := x.mapType(u.Elem())
		if reason != "" {
			return nil, reason
		}
		if elem["kind"] == "array" || elem["kind"] == "error" {
			return nil, fmt.Sprintf("type %s is not supported (array elements must be integers or bool)", t)
		}
		return ir.ArrayType(u.Len(), elem), ""
	default:
		return nil, fmt.Sprintf("type %s is not supported (only integers, bool, error and arrays of them)", t)
	}
}

func (x *extractor) collectFields() {
	x.fields = map[string]fieldInfo{}
	x.mod.State.Fields = []ir.Field{}
	for i := 0; i < x.structT.NumFields(); i++ {
		f := x.structT.Field(i)
		sp := x.span(f.Pos())
		if f.Embedded() {
			x.fields[f.Name()] = fieldInfo{name: f.Name(), reason: "embedded fields are not supported"}
			x.diag("go.unmodelled.field", "note", fmt.Sprintf("embedded field %s is not modelled", f.Name()), sp, "")
			continue
		}
		if isMutex(f.Type()) {
			x.fields[f.Name()] = fieldInfo{name: f.Name(), mutex: true}
			x.mod.State.Fields = append(x.mod.State.Fields, ir.Field{Name: f.Name(), FieldKind: "mutex", Span: sp})
			continue
		}
		ty, reason := x.mapType(f.Type())
		if reason != "" || ty["kind"] == "error" {
			if reason == "" {
				reason = "error-typed fields are not supported"
			}
			x.fields[f.Name()] = fieldInfo{name: f.Name(), reason: reason}
			x.diag("go.unmodelled.field", "note",
				fmt.Sprintf("field %s is not modelled: %s; any action that touches it is unsupported", f.Name(), reason), sp, "")
			continue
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
		case constant.Bool:
			v = ir.BoolValue(constant.BoolVal(c.Val()))
		default:
			continue
		}
		x.mod.Constants = append(x.mod.Constants, ir.Constant{Name: name, Ty: ty, Value: v, Span: x.span(c.Pos())})
	}
}

// collectSentinels finds package-level error variables that are assigned
// exactly once, in the package initializer, from errors.New(<constant>).
func (x *extractor) collectSentinels() {
	stores := map[*ssa.Global][]*ssa.Store{}
	inInit := map[*ssa.Store]bool{}
	for fn := range allFunctions(x.spkg) {
		for _, b := range fn.Blocks {
			for _, ins := range b.Instrs {
				if s, ok := ins.(*ssa.Store); ok {
					if g, ok := s.Addr.(*ssa.Global); ok && g.Pkg == x.spkg {
						stores[g] = append(stores[g], s)
						inInit[s] = fn.Name() == "init" && fn.Parent() == nil
					}
				}
			}
		}
	}
	for _, mem := range x.spkg.Members {
		g, ok := mem.(*ssa.Global)
		if !ok {
			continue
		}
		elem := g.Type().(*types.Pointer).Elem()
		if !types.Identical(elem, errorType) {
			continue
		}
		ss := stores[g]
		if len(ss) != 1 || !inInit[ss[0]] {
			continue
		}
		call, ok := ss[0].Val.(*ssa.Call)
		if !ok {
			continue
		}
		msg, ok := errorsNewMessage(call)
		if !ok {
			continue
		}
		id := g.Name()
		x.sentinels[g] = id
		x.errorIDs[id] = true
		m := msg
		x.mod.Errors = append(x.mod.Errors, ir.ErrorDecl{ID: id, Message: &m, Span: x.span(g.Pos())})
		if g.Object() != nil && g.Object().Exported() {
			x.diag("go.assumption.sentinel", "note",
				fmt.Sprintf("assumes exported error variable %s is never reassigned by other packages", id), x.span(g.Pos()), "")
		}
	}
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

func errorsNewMessage(call *ssa.Call) (string, bool) {
	callee := call.Call.StaticCallee()
	if callee == nil || callee.String() != "errors.New" || len(call.Call.Args) != 1 {
		return "", false
	}
	c, ok := call.Call.Args[0].(*ssa.Const)
	if !ok || c.Value == nil || c.Value.Kind() != constant.String {
		return "", false
	}
	return constant.StringVal(c.Value), true
}

// isTarget reports whether t is the target named type.
func (x *extractor) isTarget(t types.Type) bool {
	return types.Identical(t, x.named)
}
