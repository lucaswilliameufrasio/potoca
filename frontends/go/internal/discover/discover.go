// Package discover scans type-checked Go packages with deterministic heuristics
// to find stateful types worth verifying with Potoca, and reports whether
// today's supported Go subset can extract them.
//
// Nothing in the analysed packages is executed: only go/packages type-checking,
// AST inspection and Potoca's own read-only extractor are used.
package discover

import (
	"fmt"
	"go/ast"
	"go/constant"
	"go/token"
	"go/types"
	"path/filepath"
	"sort"
	"strings"
	"unicode"

	"golang.org/x/tools/go/packages"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/extract"
	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
)

// FormatVersion is the version of the JSON output emitted by the Go frontend's
// discover subcommand.
const FormatVersion = 1

// Category priority order (most specific/actionable first).
var categoryOrder = []string{
	"state_machine",
	"mutex",
	"counter_stock",
	"time_expiry",
	"idempotency",
	"retry",
	"money",
}

type Options struct {
	// Dir is the module or workspace directory in which Patterns are resolved.
	Dir string
	// Patterns are Go package patterns (default: ["./..."]).
	Patterns []string
}

type Report struct {
	FormatVersion int         `json:"format_version"`
	Packages      []string    `json:"packages"`
	Candidates    []Candidate `json:"candidates"`
}

type Location struct {
	File   string `json:"file"`
	Line   int    `json:"line"`
	Column int    `json:"column"`
}

type Match struct {
	Category string   `json:"category"`
	Reason   string   `json:"reason"`
	Fields   []string `json:"fields"`
	Methods  []string `json:"methods"`
}

type UnsupportedMethod struct {
	Name    string   `json:"name"`
	Reasons []string `json:"reasons"`
}

type Candidate struct {
	Language           string              `json:"language"`
	Package            string              `json:"package"`
	PkgPath            string              `json:"pkg_path"`
	Type               string              `json:"type"`
	Location           Location            `json:"location"`
	Category           string              `json:"category"`
	Reason             string              `json:"reason"`
	Matches            []Match             `json:"matches"`
	Support            string              `json:"support"` // "supported" | "partial" | "unsupported"
	SupportedMethods   []string            `json:"supported_methods"`
	UnsupportedMethods []UnsupportedMethod `json:"unsupported_methods"`
	SupportNotes       []string            `json:"support_notes"`
}

// Run analyses all packages matching opts.Patterns under opts.Dir and returns
// a deterministic discovery report.
func Run(opts Options) (*Report, error) {
	patterns := opts.Patterns
	if len(patterns) == 0 {
		patterns = []string{"./..."}
	}
	absDir, err := filepath.Abs(opts.Dir)
	if err != nil {
		return nil, err
	}
	cfg := &packages.Config{
		Mode: packages.NeedName | packages.NeedFiles | packages.NeedCompiledGoFiles |
			packages.NeedImports | packages.NeedTypes | packages.NeedTypesSizes |
			packages.NeedSyntax | packages.NeedTypesInfo,
		Dir:   absDir,
		Tests: false,
	}
	pkgs, err := packages.Load(cfg, patterns...)
	if err != nil {
		return nil, fmt.Errorf("loading packages %v: %w", patterns, err)
	}
	var errs []string
	packages.Visit(pkgs, nil, func(p *packages.Package) {
		for _, e := range p.Errors {
			errs = append(errs, e.Error())
		}
	})
	if len(errs) > 0 {
		sort.Strings(errs)
		return nil, fmt.Errorf("packages did not type-check:\n  %s", strings.Join(errs, "\n  "))
	}

	// Deduplicate loaded packages by PkgPath and sort deterministically.
	seenPkg := map[string]bool{}
	unique := make([]*packages.Package, 0, len(pkgs))
	for _, p := range pkgs {
		if p == nil || p.Types == nil || len(p.GoFiles) == 0 {
			continue
		}
		if seenPkg[p.PkgPath] {
			continue
		}
		seenPkg[p.PkgPath] = true
		unique = append(unique, p)
	}
	sort.Slice(unique, func(i, j int) bool {
		pi := packagePattern(absDir, unique[i])
		pj := packagePattern(absDir, unique[j])
		if pi != pj {
			return pi < pj
		}
		return unique[i].PkgPath < unique[j].PkgPath
	})

	candidates := []Candidate{}
	for _, pkg := range unique {
		cs := analysePackage(absDir, pkg)
		candidates = append(candidates, cs...)
	}

	sort.Slice(candidates, func(i, j int) bool {
		a, b := candidates[i], candidates[j]
		if a.Package != b.Package {
			return a.Package < b.Package
		}
		if a.Location.File != b.Location.File {
			return a.Location.File < b.Location.File
		}
		if a.Location.Line != b.Location.Line {
			return a.Location.Line < b.Location.Line
		}
		return a.Type < b.Type
	})

	return &Report{
		FormatVersion: FormatVersion,
		Packages:      patterns,
		Candidates:    candidates,
	}, nil
}

type TypeMatch struct {
	Package string `json:"package"`
	PkgPath string `json:"pkg_path"`
	Type    string `json:"type"`
}

type TypeLookup struct {
	FormatVersion int         `json:"format_version"`
	Matches       []TypeMatch `json:"matches"`
}

// FindTypes lists all package-level struct types named typeName across
// opts.Patterns under opts.Dir, regardless of whether they match discovery
// heuristics. Nothing in the analysed packages is executed.
func FindTypes(opts Options, typeName string) (*TypeLookup, error) {
	patterns := opts.Patterns
	if len(patterns) == 0 {
		patterns = []string{"./..."}
	}
	absDir, err := filepath.Abs(opts.Dir)
	if err != nil {
		return nil, err
	}
	cfg := &packages.Config{
		Mode:  packages.NeedName | packages.NeedFiles | packages.NeedCompiledGoFiles | packages.NeedTypes,
		Dir:   absDir,
		Tests: false,
	}
	pkgs, err := packages.Load(cfg, patterns...)
	if err != nil {
		return nil, fmt.Errorf("loading packages %v: %w", patterns, err)
	}
	var errs []string
	packages.Visit(pkgs, nil, func(p *packages.Package) {
		for _, e := range p.Errors {
			errs = append(errs, e.Error())
		}
	})
	if len(errs) > 0 {
		sort.Strings(errs)
		return nil, fmt.Errorf("packages did not type-check:\n  %s", strings.Join(errs, "\n  "))
	}

	seenPkg := map[string]bool{}
	matches := []TypeMatch{}
	for _, pkg := range pkgs {
		if pkg == nil || pkg.Types == nil || len(pkg.GoFiles) == 0 || seenPkg[pkg.PkgPath] {
			continue
		}
		seenPkg[pkg.PkgPath] = true
		obj := pkg.Types.Scope().Lookup(typeName)
		tn, ok := obj.(*types.TypeName)
		if !ok || tn.IsAlias() {
			continue
		}
		if _, isStruct := tn.Type().Underlying().(*types.Struct); !isStruct {
			continue
		}
		matches = append(matches, TypeMatch{
			Package: packagePattern(absDir, pkg),
			PkgPath: pkg.PkgPath,
			Type:    typeName,
		})
	}
	sort.Slice(matches, func(i, j int) bool {
		if matches[i].Package != matches[j].Package {
			return matches[i].Package < matches[j].Package
		}
		return matches[i].PkgPath < matches[j].PkgPath
	})
	return &TypeLookup{
		FormatVersion: FormatVersion,
		Matches:       matches,
	}, nil
}

func packagePattern(absDir string, pkg *packages.Package) string {
	if len(pkg.GoFiles) == 0 {
		return pkg.PkgPath
	}
	dir := filepath.Dir(pkg.GoFiles[0])
	rel, err := filepath.Rel(absDir, dir)
	if err != nil || strings.HasPrefix(rel, "..") {
		return pkg.PkgPath
	}
	rel = filepath.ToSlash(rel)
	if rel == "." || rel == "" {
		return "."
	}
	return "./" + rel
}

func relFile(absDir string, pos token.Position) Location {
	file := pos.Filename
	if rel, err := filepath.Rel(absDir, file); err == nil && !strings.HasPrefix(rel, "..") {
		file = filepath.ToSlash(rel)
	} else {
		file = filepath.ToSlash(file)
	}
	return Location{File: file, Line: pos.Line, Column: pos.Column}
}

type fieldUsage struct {
	name            string
	field           *types.Var
	reads           map[string]bool
	writes          map[string]bool
	arithInc        map[string]bool // ++, +=, x.F = x.F + ...
	arithDec        map[string]bool // --, -=, x.F = x.F - ...
	compared        map[string]bool // ==, !=, <, <=, >, >=, switch
	ordCompared     map[string]bool // <, <=, >, >=
	timeCompared    map[string]bool // Before/After/Equal/Since/Until or ordCompared with time-like expr
	constAssigned   map[string]bool // assigned a constant value in these methods
	constValues     map[string]bool // stringified constant values assigned
	earlyGuard      map[string]bool // checked in `if <uses F> { return ... }`
	mapLookupGuard  map[string]bool // map lookup in early-return guard
	mapInserted     map[string]bool // x.F[k] = ...
	lockOps         map[string]bool // Lock/Unlock/RLock/RUnlock/atomic ops
	arrayIndexWrite map[string]bool // x.F[idx] = ... or x.F[idx]++
	arrayIndexGuard map[string]bool // comparison on x.F[idx]
}

func newFieldUsage(f *types.Var) *fieldUsage {
	return &fieldUsage{
		name:            f.Name(),
		field:           f,
		reads:           map[string]bool{},
		writes:          map[string]bool{},
		arithInc:        map[string]bool{},
		arithDec:        map[string]bool{},
		compared:        map[string]bool{},
		ordCompared:     map[string]bool{},
		timeCompared:    map[string]bool{},
		constAssigned:   map[string]bool{},
		constValues:     map[string]bool{},
		earlyGuard:      map[string]bool{},
		mapLookupGuard:  map[string]bool{},
		mapInserted:     map[string]bool{},
		lockOps:         map[string]bool{},
		arrayIndexWrite: map[string]bool{},
		arrayIndexGuard: map[string]bool{},
	}
}

type structSummary struct {
	typeName    *types.TypeName
	named       *types.Named
	structT     *types.Struct
	fields      map[string]*fieldUsage
	fieldOrder  []string
	ptrMethods  []string
	valMethods  []string
	methodDecls map[string]*ast.FuncDecl
	transfers   []transferInfo
}

type transferInfo struct {
	method string
	from   []string
	to     []string
}

type methodEntry struct {
	decl  *ast.FuncDecl
	isPtr bool
}

func analysePackage(absDir string, pkg *packages.Package) []Candidate {
	// Map struct *types.TypeName -> all method AST declarations in this package,
	// resolved via go/types so type aliases and parenthesized receivers work.
	methodsByType := map[*types.TypeName][]methodEntry{}
	for _, f := range pkg.Syntax {
		for _, decl := range f.Decls {
			fd, ok := decl.(*ast.FuncDecl)
			if !ok || fd.Recv == nil || fd.Body == nil || len(fd.Recv.List) != 1 {
				continue
			}
			tn, isPtr := resolveMethodReceiver(pkg, fd)
			if tn == nil {
				continue
			}
			methodsByType[tn] = append(methodsByType[tn], methodEntry{decl: fd, isPtr: isPtr})
		}
	}

	scope := pkg.Types.Scope()
	names := scope.Names()
	sort.Strings(names)

	relPkg := packagePattern(absDir, pkg)
	var out []Candidate
	for _, name := range names {
		tn, ok := scope.Lookup(name).(*types.TypeName)
		if !ok || tn.IsAlias() {
			continue
		}
		named, ok := tn.Type().(*types.Named)
		if !ok {
			continue
		}
		st, ok := named.Underlying().(*types.Struct)
		if !ok {
			continue
		}
		sum := summarizeStruct(pkg, tn, named, st, methodsByType[tn])
		matches := evaluateHeuristics(pkg, sum)
		if len(matches) == 0 {
			continue
		}

		// Order matches canonically.
		sortMatches(matches)
		primary := matches[0]

		cand := Candidate{
			Language:           "go",
			Package:            relPkg,
			PkgPath:            pkg.PkgPath,
			Type:               tn.Name(),
			Location:           relFile(absDir, pkg.Fset.Position(tn.Pos())),
			Category:           primary.Category,
			Reason:             primary.Reason,
			Matches:            matches,
			SupportedMethods:   []string{},
			UnsupportedMethods: []UnsupportedMethod{},
			SupportNotes:       []string{},
		}
		assessSupport(absDir, relPkg, sum, &cand)
		out = append(out, cand)
	}
	return out
}

func resolveMethodReceiver(pkg *packages.Package, fd *ast.FuncDecl) (*types.TypeName, bool) {
	fn, ok := pkg.TypesInfo.Defs[fd.Name].(*types.Func)
	if !ok || fn == nil {
		return nil, false
	}
	sig, ok := fn.Type().(*types.Signature)
	if !ok || sig.Recv() == nil {
		return nil, false
	}
	t := types.Unalias(sig.Recv().Type())
	isPtr := false
	if ptr, ok := t.(*types.Pointer); ok {
		isPtr = true
		t = types.Unalias(ptr.Elem())
	}
	named, ok := t.(*types.Named)
	if !ok {
		return nil, false
	}
	return named.Obj(), isPtr
}

func summarizeStruct(
	pkg *packages.Package,
	tn *types.TypeName,
	named *types.Named,
	st *types.Struct,
	entries []methodEntry,
) *structSummary {
	sum := &structSummary{
		typeName:    tn,
		named:       named,
		structT:     st,
		fields:      map[string]*fieldUsage{},
		methodDecls: map[string]*ast.FuncDecl{},
	}
	for i := 0; i < st.NumFields(); i++ {
		f := st.Field(i)
		sum.fields[f.Name()] = newFieldUsage(f)
		sum.fieldOrder = append(sum.fieldOrder, f.Name())
	}

	sort.Slice(entries, func(i, j int) bool {
		return entries[i].decl.Name.Name < entries[j].decl.Name.Name
	})
	for _, entry := range entries {
		fd := entry.decl
		mname := fd.Name.Name
		sum.methodDecls[mname] = fd
		if entry.isPtr {
			sum.ptrMethods = append(sum.ptrMethods, mname)
		} else {
			sum.valMethods = append(sum.valMethods, mname)
		}
		var recvObj types.Object
		if len(fd.Recv.List[0].Names) > 0 {
			recvObj = pkg.TypesInfo.Defs[fd.Recv.List[0].Names[0]]
		}
		inspectMethod(pkg, sum, fd, mname, recvObj)
	}
	return sum
}

func inspectMethod(
	pkg *packages.Package,
	sum *structSummary,
	fd *ast.FuncDecl,
	method string,
	recvObj types.Object,
) {
	if recvObj == nil || fd.Body == nil {
		return
	}
	info := pkg.TypesInfo

	// fieldOf returns the fieldUsage if expr directly selects recv.F.
	fieldOf := func(e ast.Expr) *fieldUsage {
		sel, ok := unwrapParens(e).(*ast.SelectorExpr)
		if !ok {
			return nil
		}
		id, ok := unwrapParens(sel.X).(*ast.Ident)
		if !ok || info.Uses[id] != recvObj {
			return nil
		}
		return sum.fields[sel.Sel.Name]
	}

	// indexedFieldOf returns the fieldUsage if expr is recv.F[idx].
	indexedFieldOf := func(e ast.Expr) *fieldUsage {
		idx, ok := unwrapParens(e).(*ast.IndexExpr)
		if !ok {
			return nil
		}
		return fieldOf(idx.X)
	}

	// collectFields finds all receiver fields referenced anywhere in e.
	collectFields := func(e ast.Expr) []*fieldUsage {
		seen := map[string]bool{}
		var res []*fieldUsage
		ast.Inspect(e, func(n ast.Node) bool {
			if sel, ok := n.(*ast.SelectorExpr); ok {
				if fu := fieldOf(sel); fu != nil && !seen[fu.name] {
					seen[fu.name] = true
					res = append(res, fu)
				}
			}
			return true
		})
		return res
	}

	isConstExpr := func(e ast.Expr) (string, bool) {
		if tv, ok := info.Types[e]; ok && tv.Value != nil {
			return tv.Value.ExactString(), true
		}
		return "", false
	}

	methodDec := map[string]bool{}
	methodInc := map[string]bool{}
	isTransferCandidate := func(t types.Type) bool {
		return isIntOrIntArray(t) && len(enumConstantsFor(t)) < 2
	}
	recordArith := func(fu *fieldUsage, isInc bool) {
		if !isNumeric(fu.field.Type()) && !isIntOrIntArray(fu.field.Type()) {
			return
		}
		if isInc {
			fu.arithInc[method] = true
			if isTransferCandidate(fu.field.Type()) {
				methodInc[fu.name] = true
			}
		} else {
			fu.arithDec[method] = true
			if isTransferCandidate(fu.field.Type()) {
				methodDec[fu.name] = true
			}
		}
	}

	ast.Inspect(fd.Body, func(n ast.Node) bool {
		switch stmt := n.(type) {
		case *ast.SelectorExpr:
			if fu := fieldOf(stmt); fu != nil {
				fu.reads[method] = true
			}

		case *ast.IncDecStmt:
			if fu := fieldOf(stmt.X); fu != nil {
				fu.writes[method] = true
				recordArith(fu, stmt.Tok == token.INC)
			} else if fu := indexedFieldOf(stmt.X); fu != nil {
				fu.writes[method] = true
				fu.arrayIndexWrite[method] = true
				recordArith(fu, stmt.Tok == token.INC)
			}

		case *ast.AssignStmt:
			for i, lhs := range stmt.Lhs {
				var rhs ast.Expr
				if i < len(stmt.Rhs) {
					rhs = stmt.Rhs[i]
				}
				if fu := fieldOf(lhs); fu != nil {
					fu.writes[method] = true
					switch stmt.Tok {
					case token.ADD_ASSIGN:
						recordArith(fu, true)
					case token.SUB_ASSIGN:
						recordArith(fu, false)
					case token.ASSIGN:
						if rhs != nil {
							if cv, ok := isConstExpr(rhs); ok {
								fu.constAssigned[method] = true
								fu.constValues[cv] = true
							}
							if bin, ok := unwrapParens(rhs).(*ast.BinaryExpr); ok {
								if fieldOf(bin.X) == fu || fieldOf(bin.Y) == fu {
									if bin.Op == token.ADD {
										recordArith(fu, true)
									} else if bin.Op == token.SUB {
										recordArith(fu, false)
									}
								}
							}
						}
					}
				} else if fu := indexedFieldOf(lhs); fu != nil {
					fu.writes[method] = true
					if _, isMap := fu.field.Type().Underlying().(*types.Map); isMap {
						fu.mapInserted[method] = true
					} else {
						fu.arrayIndexWrite[method] = true
						if stmt.Tok == token.ADD_ASSIGN {
							recordArith(fu, true)
						} else if stmt.Tok == token.SUB_ASSIGN {
							recordArith(fu, false)
						}
					}
				}
			}

		case *ast.BinaryExpr:
			isEq := stmt.Op == token.EQL || stmt.Op == token.NEQ
			isOrd := stmt.Op == token.LSS || stmt.Op == token.LEQ || stmt.Op == token.GTR || stmt.Op == token.GEQ
			if isEq || isOrd {
				for _, side := range []ast.Expr{stmt.X, stmt.Y} {
					for _, fu := range collectFields(side) {
						fu.compared[method] = true
						if isOrd {
							fu.ordCompared[method] = true
							if isTimeLikeField(fu.field) {
								fu.timeCompared[method] = true
							}
						}
					}
					if fu := indexedFieldOf(side); fu != nil {
						fu.arrayIndexGuard[method] = true
					}
				}
			}

		case *ast.SwitchStmt:
			if stmt.Tag != nil {
				for _, fu := range collectFields(stmt.Tag) {
					fu.compared[method] = true
				}
			}

		case *ast.IfStmt:
			if isEarlyReturnBlock(stmt.Body) {
				// Collect fields used in if init (e.g. `if _, ok := s.seen[k]; ok { return ... }`)
				// and in if cond (e.g. `if seq <= p.LastSeq { return nil }`).
				if stmt.Init != nil {
					if as, ok := stmt.Init.(*ast.AssignStmt); ok {
						for _, rhs := range as.Rhs {
							if fu := indexedFieldOf(rhs); fu != nil {
								if _, isMap := fu.field.Type().Underlying().(*types.Map); isMap {
									fu.mapLookupGuard[method] = true
									fu.earlyGuard[method] = true
								}
							}
						}
					}
				}
				for _, fu := range collectFields(stmt.Cond) {
					fu.earlyGuard[method] = true
					if _, isMap := fu.field.Type().Underlying().(*types.Map); isMap {
						fu.mapLookupGuard[method] = true
					}
				}
			}

		case *ast.CallExpr:
			// Check method calls on fields: recv.mu.Lock(), recv.mu.RLock(),
			// recv.expiresAt.Before(now), recv.counter.Add(1), promoted recv.Lock(),
			// and time comparisons where a struct field is passed as argument (now.After(recv.ExpiresAt)).
			if sel, ok := unwrapParens(stmt.Fun).(*ast.SelectorExpr); ok {
				callee := sel.Sel.Name
				if fu := fieldOf(sel.X); fu != nil {
					if isMutexLike(fu.field.Type()) {
						switch callee {
						case "Lock", "Unlock", "RLock", "RUnlock", "TryLock", "TryRLock":
							fu.lockOps[method] = true
						}
					}
					if isWaitGroupType(fu.field.Type()) {
						switch callee {
						case "Add", "Done", "Wait", "Go":
							fu.lockOps[method] = true
						}
					}
					if isAtomicType(fu.field.Type()) {
						fu.lockOps[method] = true
						fu.writes[method] = true
					}
					if isTimeType(fu.field.Type()) {
						switch callee {
						case "Before", "After", "Equal", "Sub", "Compare":
							fu.timeCompared[method] = true
							fu.compared[method] = true
						}
					}
				} else if id, ok := unwrapParens(sel.X).(*ast.Ident); ok && info.Uses[id] == recvObj {
					// Promoted method call on an embedded field (e.g. embedded sync.Mutex: c.Lock()).
					if selection, ok := info.Selections[sel]; ok && len(selection.Index()) > 1 {
						emb := sum.structT.Field(selection.Index()[0])
						if fu := sum.fields[emb.Name()]; fu != nil {
							if isMutexLike(fu.field.Type()) {
								switch callee {
								case "Lock", "Unlock", "RLock", "RUnlock", "TryLock", "TryRLock":
									fu.lockOps[method] = true
								}
							} else if isWaitGroupType(fu.field.Type()) {
								switch callee {
								case "Add", "Done", "Wait", "Go":
									fu.lockOps[method] = true
								}
							} else if isAtomicType(fu.field.Type()) {
								fu.lockOps[method] = true
								fu.writes[method] = true
							}
						}
					}
				}
				// Check time.Since(recv.F), time.Until(recv.F), or now.After(recv.F) / now.Before(recv.F).
				if obj, ok := info.Uses[sel.Sel]; ok && obj.Pkg() != nil && obj.Pkg().Path() == "time" {
					isTimeFn := callee == "Since" || callee == "Until"
					isTimeMethod := false
					if fn, ok := obj.(*types.Func); ok {
						if sig, ok := fn.Type().(*types.Signature); ok && sig.Recv() != nil && isTimeType(sig.Recv().Type()) {
							switch callee {
							case "Before", "After", "Equal", "Sub", "Compare":
								isTimeMethod = true
							}
						}
					}
					if isTimeFn || isTimeMethod {
						for _, arg := range stmt.Args {
							for _, fu := range collectFields(arg) {
								if isTimeLikeField(fu.field) {
									fu.timeCompared[method] = true
									fu.compared[method] = true
								}
							}
						}
					}
				}
			}
		}
		return true
	})

	if len(methodDec) > 0 && len(methodInc) > 0 {
		// Record stock/value transfer when distinct fields decrease and increase in the same method
		// (including bidirectional transfers across branches of the same method).
		from := sortedKeys(methodDec)
		to := sortedKeys(methodInc)
		if !(len(from) == 1 && len(to) == 1 && from[0] == to[0]) {
			sum.transfers = append(sum.transfers, transferInfo{method: method, from: from, to: to})
		}
	}
}

func unwrapParens(e ast.Expr) ast.Expr {
	for {
		p, ok := e.(*ast.ParenExpr)
		if !ok {
			return e
		}
		e = p.X
	}
}

func isEarlyReturnBlock(b *ast.BlockStmt) bool {
	if b == nil || len(b.List) == 0 {
		return false
	}
	_, ok := b.List[len(b.List)-1].(*ast.ReturnStmt)
	return ok
}

func evaluateHeuristics(pkg *packages.Package, sum *structSummary) []Match {
	var matches []Match

	if m, ok := matchStateMachine(sum); ok {
		matches = append(matches, m)
	}
	if m, ok := matchMutex(sum); ok {
		matches = append(matches, m)
	}
	if m, ok := matchCounterStock(sum); ok {
		matches = append(matches, m)
	}
	if m, ok := matchTimeExpiry(sum); ok {
		matches = append(matches, m)
	}
	if m, ok := matchIdempotency(sum); ok {
		matches = append(matches, m)
	}
	if m, ok := matchRetry(sum); ok {
		matches = append(matches, m)
	}
	if m, ok := matchMoney(sum); ok {
		matches = append(matches, m)
	}

	_ = pkg
	return matches
}

// 1. State/status enums and transitions.
func matchStateMachine(sum *structSummary) (Match, bool) {
	var matchedFields []string
	methods := map[string]bool{}
	var details []string

	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		if len(fu.writes) == 0 {
			continue
		}
		enumConsts := enumConstantsFor(fu.field.Type())
		isNamedEnum := len(enumConsts) >= 2
		isStateNamed := isIntOrString(fu.field.Type()) && hasAnyToken(splitIdent(name), stateTokens)
		if !isNamedEnum && !isStateNamed {
			continue
		}
		// Require transition behaviour: field is written AND (compared or assigned >= 2 distinct constants).
		if len(fu.compared) == 0 && len(fu.constValues) < 2 {
			continue
		}
		matchedFields = append(matchedFields, name)
		for m := range fu.writes {
			methods[m] = true
		}
		for m := range fu.compared {
			methods[m] = true
		}
		if isNamedEnum {
			details = append(details, fmt.Sprintf("%s (%s with %d enum constants)", name, shortType(fu.field.Type()), len(enumConsts)))
		} else {
			details = append(details, name)
		}
	}
	if len(matchedFields) == 0 {
		return Match{}, false
	}
	ms := sortedKeys(methods)
	return Match{
		Category: "state_machine",
		Reason:   fmt.Sprintf("state transitions on %s in %s", strings.Join(details, ", "), strings.Join(ms, ", ")),
		Fields:   matchedFields,
		Methods:  ms,
	}, true
}

// 2. Mutex-protected and atomic-synchronised types.
func matchMutex(sum *structSummary) (Match, bool) {
	var fields []string
	methods := map[string]bool{}
	var kinds []string

	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		t := fu.field.Type()
		if isMutexLike(t) || isWaitGroupType(t) || isAtomicType(t) {
			fields = append(fields, name)
			kinds = append(kinds, fmt.Sprintf("%s (%s)", name, shortType(t)))
			for m := range fu.lockOps {
				methods[m] = true
			}
		}
	}
	if len(fields) == 0 {
		return Match{}, false
	}
	ms := sortedKeys(methods)
	reason := fmt.Sprintf("synchronisation field %s", strings.Join(kinds, ", "))
	if len(ms) > 0 {
		reason = fmt.Sprintf("synchronisation field %s used in %s", strings.Join(kinds, ", "), strings.Join(ms, ", "))
	}
	return Match{
		Category: "mutex",
		Reason:   reason,
		Fields:   fields,
		Methods:  ms,
	}, true
}

// 3. Counters, capacities, allocations and stock-like fields.
func matchCounterStock(sum *structSummary) (Match, bool) {
	fields := map[string]bool{}
	methods := map[string]bool{}

	// (a) Transfer between two integer fields (e.g. Available -= qty; Reserved += qty).
	hasTransfer := len(sum.transfers) > 0
	for _, tr := range sum.transfers {
		methods[tr.method] = true
		for _, f := range tr.from {
			fields[f] = true
		}
		for _, f := range tr.to {
			fields[f] = true
		}
	}

	// (b) Guarded counters / stock / bounded integer or fixed-array-of-int fields.
	var guardedNamed []string
	var multiMutated []string
	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		if !isIntOrIntArray(fu.field.Type()) || len(enumConstantsFor(fu.field.Type())) >= 2 {
			continue
		}
		mutated := len(fu.arithInc) > 0 || len(fu.arithDec) > 0 || len(fu.arrayIndexWrite) > 0
		if !mutated {
			continue
		}
		toks := splitIdent(name)
		hasGuard := len(fu.compared) > 0 || len(fu.arrayIndexGuard) > 0
		if hasAnyToken(toks, counterStockTokens) && (hasGuard || len(fu.arithInc) > 0 || len(fu.arithDec) > 0) {
			guardedNamed = append(guardedNamed, name)
			fields[name] = true
			for m := range fu.arithInc {
				methods[m] = true
			}
			for m := range fu.arithDec {
				methods[m] = true
			}
			for m := range fu.arrayIndexWrite {
				methods[m] = true
			}
			for m := range fu.compared {
				methods[m] = true
			}
		} else if hasGuard {
			multiMutated = append(multiMutated, name)
		}
	}

	if !hasTransfer && len(guardedNamed) == 0 && len(multiMutated) < 2 {
		return Match{}, false
	}
	if len(multiMutated) >= 2 {
		for _, f := range multiMutated {
			fields[f] = true
			fu := sum.fields[f]
			for m := range fu.writes {
				methods[m] = true
			}
		}
	}
	// Also include read-only capacity/limit companion fields for context.
	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		if isInt(fu.field.Type()) && hasAnyToken(splitIdent(name), capacityTokens) {
			fields[name] = true
		}
	}

	fs := sortedKeys(fields)
	ms := sortedKeys(methods)
	kind := "guarded counter/stock fields"
	if hasTransfer {
		kind = "stock transfer and counter fields"
	}
	return Match{
		Category: "counter_stock",
		Reason:   fmt.Sprintf("%s (%s) mutated in %s", kind, strings.Join(fs, ", "), strings.Join(ms, ", ")),
		Fields:   fs,
		Methods:  ms,
	}, true
}

// 4. Time, deadline, TTL and expiry fields.
func matchTimeExpiry(sum *structSummary) (Match, bool) {
	fields := map[string]bool{}
	methods := map[string]bool{}

	// Determine which methods actually mutate at least one field of the struct.
	mutatingMethods := map[string]bool{}
	for _, fu := range sum.fields {
		for m := range fu.writes {
			mutatingMethods[m] = true
		}
	}

	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		if !isTimeLikeField(fu.field) {
			continue
		}
		// Require comparison/deadline check, OR a mutating expiry/renewal method touching the field.
		if len(fu.timeCompared) > 0 {
			fields[name] = true
			for m := range fu.timeCompared {
				methods[m] = true
			}
			for m := range fu.writes {
				methods[m] = true
			}
			continue
		}
		for m := range fu.reads {
			if mutatingMethods[m] && hasAnyToken(splitIdent(m), expiryMethodTokens) {
				fields[name] = true
				methods[m] = true
			}
		}
		for m := range fu.writes {
			if hasAnyToken(splitIdent(m), expiryMethodTokens) {
				fields[name] = true
				methods[m] = true
			}
		}
	}
	if len(fields) == 0 {
		return Match{}, false
	}
	fs := sortedKeys(fields)
	ms := sortedKeys(methods)
	return Match{
		Category: "time_expiry",
		Reason:   fmt.Sprintf("time/expiry checks on %s in %s", strings.Join(fs, ", "), strings.Join(ms, ", ")),
		Fields:   fs,
		Methods:  ms,
	}, true
}

// 5. Idempotency keys, deduplication and sequence watermarks.
func matchIdempotency(sum *structSummary) (Match, bool) {
	fields := map[string]bool{}
	methods := map[string]bool{}

	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		toks := splitIdent(name)
		if !isIdempotencyFieldName(toks) {
			continue
		}
		// Map-based dedup: lookup in early-return guard + insert in method.
		if len(fu.mapLookupGuard) > 0 && len(fu.mapInserted) > 0 {
			fields[name] = true
			for m := range fu.mapLookupGuard {
				methods[m] = true
			}
			for m := range fu.mapInserted {
				methods[m] = true
			}
			continue
		}
		// Scalar/watermark dedup: checked in early-return guard AND written in a method.
		if len(fu.earlyGuard) > 0 && len(fu.writes) > 0 {
			fields[name] = true
			for m := range fu.earlyGuard {
				methods[m] = true
			}
			for m := range fu.writes {
				methods[m] = true
			}
		}
	}
	if len(fields) == 0 {
		return Match{}, false
	}
	fs := sortedKeys(fields)
	ms := sortedKeys(methods)
	return Match{
		Category: "idempotency",
		Reason:   fmt.Sprintf("duplicate/stale guard and update on %s in %s", strings.Join(fs, ", "), strings.Join(ms, ", ")),
		Fields:   fs,
		Methods:  ms,
	}, true
}

// 6. Retry counters and attempt limits.
func matchRetry(sum *structSummary) (Match, bool) {
	fields := map[string]bool{}
	methods := map[string]bool{}

	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		if !isInt(fu.field.Type()) {
			continue
		}
		if !hasAnyToken(splitIdent(name), retryTokens) {
			continue
		}
		// Require both arithmetic mutation and comparison (limit/backoff check).
		mutated := len(fu.arithInc) > 0 || len(fu.arithDec) > 0
		if !mutated || len(fu.compared) == 0 {
			continue
		}
		fields[name] = true
		for m := range fu.arithInc {
			methods[m] = true
		}
		for m := range fu.arithDec {
			methods[m] = true
		}
		for m := range fu.compared {
			methods[m] = true
		}
	}
	if len(fields) == 0 {
		return Match{}, false
	}
	fs := sortedKeys(fields)
	ms := sortedKeys(methods)
	return Match{
		Category: "retry",
		Reason:   fmt.Sprintf("retry/attempt tracking on %s in %s", strings.Join(fs, ", "), strings.Join(ms, ", ")),
		Fields:   fs,
		Methods:  ms,
	}, true
}

// 7. Money-like balances, debits, credits, charges and refunds.
func matchMoney(sum *structSummary) (Match, bool) {
	fields := map[string]bool{}
	methods := map[string]bool{}

	for _, name := range sum.fieldOrder {
		fu := sum.fields[name]
		if !isNumeric(fu.field.Type()) {
			continue
		}
		if !hasAnyToken(splitIdent(name), moneyTokens) {
			continue
		}
		// Require arithmetic mutation (credit/debit/increment/decrement), not plain DTO setters.
		if len(fu.arithInc) == 0 && len(fu.arithDec) == 0 {
			continue
		}
		fields[name] = true
		for m := range fu.arithInc {
			methods[m] = true
		}
		for m := range fu.arithDec {
			methods[m] = true
		}
	}
	if len(fields) == 0 {
		return Match{}, false
	}
	fs := sortedKeys(fields)
	ms := sortedKeys(methods)
	return Match{
		Category: "money",
		Reason:   fmt.Sprintf("money-like arithmetic on %s in %s", strings.Join(fs, ", "), strings.Join(ms, ", ")),
		Fields:   fs,
		Methods:  ms,
	}, true
}

func assessSupport(absDir, relPkg string, sum *structSummary, cand *Candidate) {
	if sum.named.TypeParams().Len() > 0 {
		cand.Support = "unsupported"
		cand.SupportNotes = []string{"generic struct types are not supported yet"}
		return
	}
	mset := types.NewMethodSet(types.NewPointer(sum.named))
	if mset.Len() == 0 {
		cand.Support = "unsupported"
		cand.SupportNotes = []string{"no methods declared on this type"}
		return
	}

	mod, err := extract.Extract(extract.Options{
		Dir:      absDir,
		Pattern:  relPkg,
		TypeName: sum.typeName.Name(),
	})
	if err != nil {
		cand.Support = "unsupported"
		cand.SupportNotes = []string{err.Error()}
		return
	}

	diagByProc := map[string][]string{}
	notesSet := map[string]bool{}
	for _, d := range mod.Diagnostics {
		if d.Procedure != "" {
			if d.Severity == "error" || d.Severity == "warning" {
				diagByProc[d.Procedure] = append(diagByProc[d.Procedure], d.Message)
			}
		} else if d.Code == "go.unmodelled.field" {
			notesSet[d.Message] = true
		}
	}

	supported := []string{}
	unsupported := []UnsupportedMethod{}
	for _, p := range mod.Procedures {
		if p.Supported {
			supported = append(supported, p.Name)
		} else {
			reasons := dedupSorted(diagByProc[p.Name])
			if len(reasons) == 0 {
				reasons = []string{"uses constructs outside the supported Go subset"}
			}
			unsupported = append(unsupported, UnsupportedMethod{
				Name:    p.Name,
				Reasons: reasons,
			})
		}
	}
	sort.Strings(supported)
	sort.Slice(unsupported, func(i, j int) bool { return unsupported[i].Name < unsupported[j].Name })

	cand.SupportedMethods = supported
	cand.UnsupportedMethods = unsupported
	cand.SupportNotes = sortedKeys(notesSet)

	switch {
	case len(supported) > 0 && len(unsupported) == 0:
		cand.Support = "supported"
	case len(supported) > 0 && len(unsupported) > 0:
		cand.Support = "partial"
	default:
		cand.Support = "unsupported"
	}
}

// --- Type and identifier helpers ---

func enumConstantsFor(t types.Type) []string {
	n, ok := types.Unalias(t).(*types.Named)
	if !ok || n.Obj() == nil || n.Obj().Pkg() == nil {
		return nil
	}
	if !isIntOrString(n.Underlying()) {
		return nil
	}
	scope := n.Obj().Pkg().Scope()
	var vals []string
	for _, name := range scope.Names() {
		c, ok := scope.Lookup(name).(*types.Const)
		if !ok || !types.Identical(c.Type(), n) {
			continue
		}
		if c.Val().Kind() == constant.Int || c.Val().Kind() == constant.String {
			vals = append(vals, name)
		}
	}
	sort.Strings(vals)
	return vals
}

func isInt(t types.Type) bool {
	b, ok := t.Underlying().(*types.Basic)
	return ok && b.Info()&types.IsInteger != 0
}

func isNumeric(t types.Type) bool {
	b, ok := t.Underlying().(*types.Basic)
	return ok && (b.Info()&types.IsInteger != 0 || b.Info()&types.IsFloat != 0)
}

func isIntOrString(t types.Type) bool {
	b, ok := t.Underlying().(*types.Basic)
	return ok && (b.Info()&types.IsInteger != 0 || b.Info()&types.IsString != 0)
}

func isIntOrIntArray(t types.Type) bool {
	if isInt(t) {
		return true
	}
	if a, ok := t.Underlying().(*types.Array); ok {
		return isInt(a.Elem())
	}
	return false
}

func isMutexLike(t types.Type) bool {
	n, ok := types.Unalias(t).(*types.Named)
	if !ok || n.Obj().Pkg() == nil || n.Obj().Pkg().Path() != "sync" {
		return false
	}
	return n.Obj().Name() == "Mutex" || n.Obj().Name() == "RWMutex"
}

func isWaitGroupType(t types.Type) bool {
	n, ok := types.Unalias(t).(*types.Named)
	return ok && n.Obj().Pkg() != nil && n.Obj().Pkg().Path() == "sync" && n.Obj().Name() == "WaitGroup"
}

func isAtomicType(t types.Type) bool {
	n, ok := types.Unalias(t).(*types.Named)
	return ok && n.Obj().Pkg() != nil && n.Obj().Pkg().Path() == "sync/atomic"
}

func isTimeType(t types.Type) bool {
	n, ok := types.Unalias(t).(*types.Named)
	if !ok || n.Obj().Pkg() == nil || n.Obj().Pkg().Path() != "time" {
		return false
	}
	return n.Obj().Name() == "Time" || n.Obj().Name() == "Duration"
}

func isTimeLikeField(f *types.Var) bool {
	if isTimeType(f.Type()) {
		return true
	}
	if !isInt(f.Type()) {
		return false
	}
	toks := splitIdent(f.Name())
	if len(toks) >= 2 && toks[len(toks)-1] == "at" {
		return true
	}
	return hasAnyToken(toks, timeTokens)
}

func shortType(t types.Type) string {
	if n, ok := types.Unalias(t).(*types.Named); ok && n.Obj() != nil {
		if n.Obj().Pkg() != nil {
			return n.Obj().Pkg().Name() + "." + n.Obj().Name()
		}
		return n.Obj().Name()
	}
	return t.String()
}

// splitIdent splits CamelCase and snake_case Go identifiers into lower-case tokens.
func splitIdent(s string) []string {
	var out []string
	var cur []rune
	runes := []rune(s)
	flush := func() {
		if len(cur) > 0 {
			out = append(out, strings.ToLower(string(cur)))
			cur = cur[:0]
		}
	}
	for i, r := range runes {
		if r == '_' {
			flush()
			continue
		}
		if i > 0 && unicode.IsUpper(r) {
			prev := runes[i-1]
			nextLower := i+1 < len(runes) && unicode.IsLower(runes[i+1])
			if unicode.IsLower(prev) || unicode.IsDigit(prev) || (unicode.IsUpper(prev) && nextLower) {
				flush()
			}
		}
		cur = append(cur, r)
	}
	flush()
	return out
}

func hasAnyToken(toks []string, set map[string]bool) bool {
	for _, t := range toks {
		if set[t] {
			return true
		}
	}
	return false
}

func isIdempotencyFieldName(toks []string) bool {
	if hasAnyToken(toks, idempotencyTokens) {
		return true
	}
	for i := 0; i+1 < len(toks); i++ {
		pair := toks[i] + "_" + toks[i+1]
		if idempotencyBigrams[pair] {
			return true
		}
	}
	return false
}

func sortMatches(matches []Match) {
	rank := map[string]int{}
	for i, c := range categoryOrder {
		rank[c] = i
	}
	sort.Slice(matches, func(i, j int) bool {
		ri, ok1 := rank[matches[i].Category]
		if !ok1 {
			ri = len(categoryOrder)
		}
		rj, ok2 := rank[matches[j].Category]
		if !ok2 {
			rj = len(categoryOrder)
		}
		if ri != rj {
			return ri < rj
		}
		return matches[i].Reason < matches[j].Reason
	})
}

func sortedKeys(m map[string]bool) []string {
	out := make([]string, 0, len(m))
	for k := range m {
		out = append(out, k)
	}
	sort.Strings(out)
	return out
}

func dedupSorted(in []string) []string {
	m := map[string]bool{}
	for _, s := range in {
		if s != "" {
			m[s] = true
		}
	}
	return sortedKeys(m)
}

var stateTokens = map[string]bool{
	"state":  true,
	"status": true,
	"phase":  true,
	"stage":  true,
	"mode":   true,
}

var counterStockTokens = map[string]bool{
	"available": true,
	"reserved":  true,
	"sold":      true,
	"capacity":  true,
	"cap":       true,
	"stock":     true,
	"quota":     true,
	"limit":     true,
	"count":     true,
	"counter":   true,
	"total":     true,
	"used":      true,
	"uses":      true,
	"tickets":   true,
	"seats":     true,
	"issued":    true,
	"remaining": true,
	"active":    true,
	"inflight":  true,
	"pending":   true,
	"slots":     true,
	"leases":    true,
	"tokens":    true,
	"credits":   true,
	"permits":   true,
	"units":     true,
	"qty":       true,
	"quantity":  true,
	"captures":  true,
	"refunds":   true,
	"refunded":  true,
	"charges":   true,
	"items":     true,
	"allocated": true,
	"held":      true,
	"free":      true,
	"holder":    true,
}

var capacityTokens = map[string]bool{
	"capacity": true,
	"cap":      true,
	"limit":    true,
	"max":      true,
	"quota":    true,
	"total":    true,
	"budget":   true,
}

var timeTokens = map[string]bool{
	"time":      true,
	"timestamp": true,
	"ts":        true,
	"deadline":  true,
	"expiry":    true,
	"expires":   true,
	"expired":   true,
	"ttl":       true,
	"timeout":   true,
	"until":     true,
	"since":     true,
	"clock":     true,
	"epoch":     true,
	"lease":     true,
	"window":    true,
}

var expiryMethodTokens = map[string]bool{
	"expire":  true,
	"timeout": true,
	"renew":   true,
	"extend":  true,
	"evict":   true,
	"gc":      true,
	"sweep":   true,
}

var idempotencyTokens = map[string]bool{
	"idempotency": true,
	"idem":        true,
	"dedup":       true,
	"dedupe":      true,
	"seen":        true,
	"processed":   true,
	"applied":     true,
	"nonce":       true,
	"watermark":   true,
	"seq":         true,
	"sequence":    true,
}

var idempotencyBigrams = map[string]bool{
	"last_seq":    true,
	"last_event":  true,
	"event_id":    true,
	"msg_id":      true,
	"message_id":  true,
	"request_id":  true,
	"req_id":      true,
	"delivery_id": true,
	"webhook_id":  true,
	"idemp_key":   true,
}

var retryTokens = map[string]bool{
	"retry":        true,
	"retries":      true,
	"attempt":      true,
	"attempts":     true,
	"backoff":      true,
	"redelivery":   true,
	"redeliveries": true,
}

var moneyTokens = map[string]bool{
	"balance":  true,
	"amount":   true,
	"cents":    true,
	"price":    true,
	"fee":      true,
	"fees":     true,
	"cost":     true,
	"credit":   true,
	"credits":  true,
	"debit":    true,
	"debits":   true,
	"charge":   true,
	"charges":  true,
	"refund":   true,
	"refunds":  true,
	"payout":   true,
	"deposit":  true,
	"withdraw": true,
	"escrow":   true,
	"ledger":   true,
	"funds":    true,
	"wallet":   true,
	"paid":     true,
	"owed":     true,
	"capture":  true,
	"captures": true,
}

// Keep ir imported if future helpers reference it; currently used via extract.
var _ = ir.ProtocolVersion
