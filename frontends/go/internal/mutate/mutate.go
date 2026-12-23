// Package mutate lists source-level mutants of the methods under verification.
// Mutants are applied by the caller through build overlays, so the original
// files are never modified.
package mutate

import (
	"go/ast"
	"go/token"
	"os"
	"sort"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/extract"
)

type Mutant struct {
	ID          string `json:"id"`
	Method      string `json:"method"`
	File        string `json:"file"`
	Start       int    `json:"start"`
	End         int    `json:"end"`
	Original    string `json:"original"`
	Replacement string `json:"replacement"`
	Line        int    `json:"line"`
	Column      int    `json:"column"`
	Operator    string `json:"operator"`
}

var swaps = map[token.Token][]token.Token{
	token.LSS:        {token.LEQ},
	token.LEQ:        {token.LSS},
	token.GTR:        {token.GEQ},
	token.GEQ:        {token.GTR},
	token.EQL:        {token.NEQ},
	token.NEQ:        {token.EQL},
	token.ADD:        {token.SUB},
	token.SUB:        {token.ADD},
	token.ADD_ASSIGN: {token.SUB_ASSIGN},
	token.SUB_ASSIGN: {token.ADD_ASSIGN},
	token.LAND:       {token.LOR},
	token.LOR:        {token.LAND},
}

// List returns the mutants of the selected methods of opts.TypeName and of the
// functions inlined into them.
func List(opts extract.Options) ([]Mutant, error) {
	prog, err := extract.Load(opts)
	if err != nil {
		return nil, err
	}
	pkg := prog.Target
	inlined, err := extract.Inlined(opts, prog)
	if err != nil {
		return nil, err
	}
	reached := map[token.Pos]bool{}
	for _, fn := range inlined {
		if fd, ok := fn.Syntax().(*ast.FuncDecl); ok {
			reached[fd.Pos()] = true
		}
	}
	want := map[string]bool{}
	for _, m := range opts.Methods {
		want[m] = true
	}
	out := []Mutant{}
	files := append([]*ast.File(nil), pkg.Syntax...)
	for _, d := range prog.Deps {
		files = append(files, d.Syntax...)
	}
	for i, file := range files {
		inTarget := i < len(pkg.Syntax)
		fname := pkg.Fset.File(file.Pos()).Name()
		src, ok := opts.Overlay[fname]
		if !ok {
			src, err = os.ReadFile(fname)
			if err != nil {
				return nil, err
			}
		}
		for _, decl := range file.Decls {
			fd, ok := decl.(*ast.FuncDecl)
			if !ok || fd.Body == nil {
				continue
			}
			action := inTarget && fd.Recv != nil && receiverIs(fd, opts.TypeName) &&
				(len(want) == 0 || want[fd.Name.Name])
			if !action && !reached[fd.Pos()] {
				continue
			}
			method := fd.Name.Name
			add := func(start, end token.Pos, repl, op string) {
				s := pkg.Fset.Position(start)
				e := pkg.Fset.Position(end)
				out = append(out, Mutant{
					Method:      method,
					File:        fname,
					Start:       s.Offset,
					End:         e.Offset,
					Original:    string(src[s.Offset:e.Offset]),
					Replacement: repl,
					Line:        s.Line,
					Column:      s.Column,
					Operator:    op,
				})
			}
			ast.Inspect(fd.Body, func(n ast.Node) bool {
				switch n := n.(type) {
				case *ast.BinaryExpr:
					for _, to := range swaps[n.Op] {
						add(n.OpPos, n.OpPos+token.Pos(len(n.Op.String())), to.String(), "swap-operator")
					}
				case *ast.AssignStmt:
					for _, to := range swaps[n.Tok] {
						add(n.TokPos, n.TokPos+token.Pos(len(n.Tok.String())), to.String(), "swap-assign")
					}
					if isFieldWrite(n) {
						add(n.Pos(), n.End(), "", "delete-field-write")
					}
				case *ast.IncDecStmt:
					if n.Tok == token.INC {
						add(n.TokPos, n.TokPos+2, "--", "swap-incdec")
					} else {
						add(n.TokPos, n.TokPos+2, "++", "swap-incdec")
					}
					if _, ok := n.X.(*ast.SelectorExpr); ok {
						add(n.Pos(), n.End(), "", "delete-field-write")
					}
				case *ast.IfStmt:
					add(n.Cond.Pos(), n.Cond.End(), "false", "disable-branch")
				}
				return true
			})
		}
	}
	sort.SliceStable(out, func(i, j int) bool {
		if out[i].File != out[j].File {
			return out[i].File < out[j].File
		}
		return out[i].Start < out[j].Start
	})
	for i := range out {
		out[i].ID = "m" + itoa(i+1)
	}
	return out, nil
}

func itoa(i int) string {
	if i == 0 {
		return "0"
	}
	var b []byte
	for i > 0 {
		b = append([]byte{byte('0' + i%10)}, b...)
		i /= 10
	}
	return string(b)
}

func receiverIs(fd *ast.FuncDecl, name string) bool {
	if len(fd.Recv.List) != 1 {
		return false
	}
	t := fd.Recv.List[0].Type
	if star, ok := t.(*ast.StarExpr); ok {
		t = star.X
	}
	id, ok := t.(*ast.Ident)
	return ok && id.Name == name
}

// isFieldWrite reports whether the statement assigns to a selector (x.f = ...).
func isFieldWrite(n *ast.AssignStmt) bool {
	if n.Tok == token.DEFINE || len(n.Lhs) != 1 {
		return false
	}
	_, ok := n.Lhs[0].(*ast.SelectorExpr)
	return ok
}
