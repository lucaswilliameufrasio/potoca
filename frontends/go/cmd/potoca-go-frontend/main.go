// Command potoca-go-frontend is the Go frontend of Potoca. The Rust CLI runs it
// as a separate process and reads versioned JSON from its standard output.
//
//	potoca-go-frontend version
//	potoca-go-frontend extract -dir DIR -package PATTERN -type NAME [-methods A,B]
//	potoca-go-frontend mutants -dir DIR -package PATTERN -type NAME [-methods A,B]
//	potoca-go-frontend discover -dir DIR [PATTERN...]
//	potoca-go-frontend find-type -dir DIR -type NAME [PATTERN...]
//
// Exit codes: 0 success, 2 the package could not be analysed, 64 usage error.
package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"strings"

	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/discover"
	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/extract"
	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/ir"
	"github.com/lucaswilliameufrasio/potoca/frontends/go/internal/mutate"
)

func main() {
	defer func() {
		if r := recover(); r != nil {
			fmt.Fprintf(os.Stderr, "potoca-go-frontend internal error: %v\n", r)
			os.Exit(70)
		}
	}()
	if len(os.Args) < 2 {
		usage()
	}
	switch os.Args[1] {
	case "version":
		writeJSON(map[string]any{"protocol_version": ir.ProtocolVersion, "frontend": "go"})
	case "extract":
		opts := parse("extract")
		mod, err := extract.Extract(opts)
		if err != nil {
			fail(err)
		}
		writeJSON(mod)
	case "mutants":
		opts := parse("mutants")
		ms, err := mutate.List(opts)
		if err != nil {
			fail(err)
		}
		writeJSON(ms)
	case "discover":
		opts := parseDiscover()
		rep, err := discover.Run(opts)
		if err != nil {
			fail(err)
		}
		writeJSON(rep)
	case "find-type":
		opts, typeName := parseFindType()
		res, err := discover.FindTypes(opts, typeName)
		if err != nil {
			fail(err)
		}
		writeJSON(res)
	default:
		usage()
	}
}

func parseFindType() (discover.Options, string) {
	fs := flag.NewFlagSet("find-type", flag.ExitOnError)
	dir := fs.String("dir", ".", "module directory")
	typ := fs.String("type", "", "struct type name")
	_ = fs.Parse(os.Args[2:])
	if *typ == "" {
		fmt.Fprintln(os.Stderr, "-type is required")
		os.Exit(64)
	}
	abs, err := filepath.Abs(*dir)
	if err != nil {
		fail(err)
	}
	return discover.Options{
		Dir:      abs,
		Patterns: fs.Args(),
	}, *typ
}

func parseDiscover() discover.Options {
	fs := flag.NewFlagSet("discover", flag.ExitOnError)
	dir := fs.String("dir", ".", "module directory")
	_ = fs.Parse(os.Args[2:])
	abs, err := filepath.Abs(*dir)
	if err != nil {
		fail(err)
	}
	return discover.Options{
		Dir:      abs,
		Patterns: fs.Args(),
	}
}

func parse(name string) extract.Options {
	fs := flag.NewFlagSet(name, flag.ExitOnError)
	dir := fs.String("dir", ".", "module directory")
	pkg := fs.String("package", "", "package pattern (exactly one package)")
	typ := fs.String("type", "", "struct type name")
	methods := fs.String("methods", "", "comma-separated methods (default: all methods)")
	overlay := fs.String("overlay", "", "JSON file mapping absolute paths to replacement file paths")
	_ = fs.Parse(os.Args[2:])
	if *pkg == "" || *typ == "" {
		fmt.Fprintln(os.Stderr, "-package and -type are required")
		os.Exit(64)
	}
	abs, err := filepath.Abs(*dir)
	if err != nil {
		fail(err)
	}
	opts := extract.Options{Dir: abs, Pattern: *pkg, TypeName: *typ}
	if *methods != "" {
		for _, m := range strings.Split(*methods, ",") {
			if m = strings.TrimSpace(m); m != "" {
				opts.Methods = append(opts.Methods, m)
			}
		}
	}
	if *overlay != "" {
		raw, err := os.ReadFile(*overlay)
		if err != nil {
			fail(err)
		}
		var spec struct {
			Replace map[string]string `json:"Replace"`
		}
		if err := json.Unmarshal(raw, &spec); err != nil {
			fail(fmt.Errorf("overlay: %w", err))
		}
		opts.Overlay = map[string][]byte{}
		for target, src := range spec.Replace {
			data, err := os.ReadFile(src)
			if err != nil {
				fail(err)
			}
			opts.Overlay[target] = data
		}
	}
	return opts
}

func writeJSON(v any) {
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", "  ")
	if err := enc.Encode(v); err != nil {
		fail(err)
	}
}

func fail(err error) {
	fmt.Fprintln(os.Stderr, err)
	os.Exit(2)
}

func usage() {
	fmt.Fprintln(os.Stderr, "usage: potoca-go-frontend version | extract | mutants | discover ...")
	os.Exit(64)
}
