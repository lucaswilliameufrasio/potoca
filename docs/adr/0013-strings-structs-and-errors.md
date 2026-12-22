# 0013. Strings, structs and wrapped errors as values

Date: 2026-12-21 · Status: Accepted

## Context

A survey of two real Go code bases ranked what blocks methods that only
compute (no I/O): strings, nested structs, value receivers and
`fmt.Errorf`/`errors.Is` come first, ahead of maps, `sync.RWMutex` and
`sync/atomic`. They are also prerequisites for slices and maps of structs
(ADR 0012), so they are done first.

## Decision

- **Strings are opaque.** They can be constants, stored, passed, returned and
  compared with `==`, `!=` and `switch`. Concatenation, `len`, indexing,
  ordering and the `strings` package are diagnostics. In TLA+ a string is
  written with an injective encoding (every character outside printable
  ASCII is escaped, and so is the escape character) and a prefix that keeps
  it apart from error values, so two different Go strings are never the same
  TLA+ value. Constants that are not valid UTF-8 are a diagnostic.
- **Structs are records.** A field of struct type is modelled if its fields
  are. Registers, locals, parameters and results can hold structs and arrays.
- **Copying a struct or array out of or into shared state is not atomic.** Go
  copies it word by word, so the frontend emits one load or store per scalar
  leaf, each its own step (ADR 0006). More than 64 leaves is a diagnostic.
  Races are compared per leaf (`Cfg.Limit` and `Cfg.Name` are different
  locations; all elements of an array are one).
- **Unmodelled struct fields** (channels, interfaces, a nested mutex, ...) make
  the struct *partial*: its other fields can be used, but copying or
  comparing the whole value is a diagnostic, because the copy would drop
  something.
- **Value receivers** follow from this: calling one copies the receiver. They
  can be actions too, as can methods promoted from embedded structs.
- **Errors are identified by where they are made.** `errors.New` and
  `fmt.Errorf` each denote one error per source location; `%w` records what
  it wraps, and `errors.Is` walks that chain. Two errors made by the same
  statement at different times are different in Go, so comparing two errors
  is allowed only when one side is `nil` or a sentinel. `fmt.Errorf` accepts
  a constant format, at most one `%w`, and arguments that cannot run user
  code (no `String`, `Error`, `Format` or `GoString` methods of the program).

## Consequences

- Contracts gain string literals, `Cfg.Limit` paths and YAML maps for struct
  values.
- The differential test compares error messages when they are known statically,
  and only whether an error was returned when they are not.
- Racy struct copies can be seen half done, as in Go.
