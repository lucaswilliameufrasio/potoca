# CLI reference

```text
potoca [-C <dir>] <command> [options]
```

`-C <dir>` runs as if started in `<dir>`. Potoca looks for `potoca.toml` in
the directory and its parents.

## Commands

### `potoca init`

Creates `potoca.toml`, `.potoca/contracts/` and `.potoca/.gitignore` (which
ignores `.potoca/out/`). It never overwrites existing files.

### `potoca doctor`

Checks every prerequisite and prints where each one was found: the
configuration, the language frontends the project's contracts need, Java
(11 or newer), TLC (with digest verification) and the network sandbox.
Exits 0 only if verification can run, and 4 otherwise, also outside a
project. A missing sandbox is a failure only with
`backends.tlc.sandbox = "required"`. A Rust project needs the pinned
nightly only to build or run `potoca-rust-frontend`.

### `potoca tools install [tlc]`

Downloads `tla2tools.jar` 1.8.0 (rev `7c00e6c`) over HTTPS from an unmodified
copy in the Potoca releases, because the TLA+ project replaces the file of its
1.8.0 release with new builds (ADR 0018). Checks its SHA-256 against the value compiled into Potoca, and stores
it under `$POTOCA_HOME` (default `$XDG_DATA_HOME/potoca` or
`~/.local/share/potoca`). This is the only command that uses the network.

### `potoca discover [packages…] [options]`

Scans type-checked Go packages (default `./...`) with deterministic heuristics
and reports stateful types worth verifying. Nothing in the analysed project
executes (`CGO_ENABLED=0`, `GOTOOLCHAIN=local`). A Rust project is refused:
`discover` analyses Go only. Without a Go module here or above, it fails and
names the subdirectories that have one: in a repository with several
languages, run Potoca in the directory of the module.

Each candidate reports its `file:line`, matched categories (`state_machine`,
`mutex`, `counter_stock`, `time_expiry`, `idempotency`, `retry`, `money`), the
reason for each match, and whether today's Go subset supports it (`supported`,
`partial`, or `unsupported`, checked against the real Go extractor).

| Option | Effect |
|---|---|
| `--format human\|text\|json` | Output format (default human). JSON conforms to [`schemas/discover.schema.json`](../schemas/discover.schema.json). |
| `--category <name>` | Filter to candidates matching one or more categories (repeatable). |
| `--supported-only` | Show only `supported` and `partial` candidates. |

Relative patterns start from the directory given with `-C` (or the current
one), and then from the project's root. Without patterns it is the whole
project. Reports name packages from the root, as contracts do.

### `potoca suggest <type> [options]`

Generates an **unreviewed draft contract** with candidate invariants derived
deterministically from the extracted IR, then checks every candidate with TLC
for truth and vacuity where today's subset allows it. Nothing in the analysed
project executes (`CGO_ENABLED=0`, `GOTOOLCHAIN=local`). A Rust project is
refused: `suggest` analyses Go only.

Drafts are marked with `draft: true` and a warning banner, stored apart from
approved contracts under `.potoca/suggestions/<slug>.draft.yaml`, never
overwrite an existing file, and are never counted by `potoca verify` until
reviewed, stripped of `draft: true`, and promoted to
`.potoca/contracts/<name>.proof.yaml`.

Candidates that fail TLC are **not** dropped silently: they are reported as
`DOES NOT HOLD` findings (with a counterexample summary) in the CLI output,
JSON report and draft comments, and are never placed under `invariants:`.
Candidates that are trivially true or unsatisfiable are reported as `VACUOUS`.
If any action never changes state under the synthesized initial state/domains,
or if the vacuity check itself could not establish every action (bounded,
timed out, or failed), passing candidates are reported as `VACUOUS (ACTIONS)`
(`vacuous_actions`) or `VACUITY UNVERIFIED` (`vacuity_inconclusive`) with
status `INCONCLUSIVE`, are not counted as confirmed, and are kept out of
`invariants:`. Candidates explored only up to a call/length bound or alongside
an inconclusive/bounded safety check are reported as `CONFIRMED (BOUND)`
(`BOUNDED_VERIFIED`), preserving the bound in the draft. So are candidates
next to a data race, which hold in every sequentially consistent interleaving
only. Drafts never turn the race check off. Fields that are not modelled are
listed.

| Option | Effect |
|---|---|
| `<type>` | `<package>.<Type>` (e.g. `./correct/inventory.Inventory`) or `<Type>` (auto-resolved when unique in the project). Relative packages work as in `discover`. |
| `--package <pattern>` | Go package pattern (overrides the package part of `<type>`). |
| `-o, --output <file>` | Draft output path, relative to the directory given with `-C` (or the current one). Refuses existing files, `*.proof.yaml` names, and configured `paths.contracts` directories. |
| `--format human\|text\|json` | Output format (default human). JSON conforms to [`schemas/suggest.schema.json`](../schemas/suggest.schema.json). |
| `--callers <N>` | Number of concurrent callers in the draft (default 1). |
| `--max-calls <N>` | Optional call bound for the draft, at most 2147483647. |
| `--max-len <N>` | Optional slice/map length bound (1–32; set automatically to `3` when any action can grow a slice or map). |
| `--timeout <s>` | Override the TLC timeout per check. |
| `--no-write` | Print the report without writing a draft file to disk. |

### `potoca check [contracts…] [--format human|json|sarif]`

Parses contracts, extracts the model and type-checks every expression
against it, without model checking. It is fast enough for a pre-commit hook.
Unsupported Go constructs are reported here, and so are fields that are not
part of the model. SARIF has one result per diagnostic and per contract that
cannot be verified.

### `potoca verify [contracts…] [options]`

The main command. Contracts can be given as file paths or names. With none,
or with `./...`, every contract runs.

| Option | Effect |
|---|---|
| `--format human\|json\|sarif` | Output format (default human). JSON is an array of results; SARIF is 2.1.0 with code flows, and with the assumptions of each contract in the run's properties. |
| `--changed` | Reuse stored results whose inputs did not change (contract text, source hash, `go.mod`, the Go toolchain and frontend, Java, TLC version and settings, Potoca version). A result with an `ERROR` is never reused. Only results that Potoca wrote on this machine are reused (see [Stored results](#stored-results)). With `--exec`, counterexamples are replayed and `--conformance` runs again: only results that need neither are reused. |
| `--exec` | Run project code in this run, to replay counterexamples and for `--conformance`. Without it, replays are reported as not run. |
| `--no-exec` | Never run project code. This is the default. |
| `--conformance` | Differential test: model versus compiled code on random call sequences. Requires `--exec`. |
| `--no-vacuity` | Skip vacuity checks. |
| `--timeout <s>` | Override the TLC timeout. |
| `--backend tlc` | The only backend for now. |
| `-v` | Show every step, assumptions and notes. |

Results are stored as `.potoca/out/results/<id>.json`, and the latest run as
`.potoca/out/last.json`. The generated TLA+ for each contract is kept in
`.potoca/out/models/<name>/`.

### `potoca model-check [contracts…]`

Same as `verify` without `--exec`: never runs project code.

### `potoca explain [<id>|last] [--property <name>]`

Prints a stored result in full: every step of each counterexample, the
assumptions, the exploration statistics and the notes.

### `potoca reproduce [<id>|last]`

Replays the counterexamples of a stored result on the real implementation.
Running this command is consent to execute the project's code. Exit 1 means at least one counterexample reproduced. If the
implementation does something else than the model of the same code, that is a
defect in Potoca: exit 4. If the code or the contract changed since, exit 2.

### `potoca report [<id>|last] --format human|json|sarif`

Re-emits stored results in another format, for example SARIF for code
scanning after a human-readable run.

### `potoca contracts diff [contracts…] [--base <rev>] [--strict]`

Compares contracts with a git revision (default `HEAD`) and lists
weakening changes, deleted contracts included. With arguments, only the named
contracts count; a deleted one goes by its old name or path, also outside of
`paths.contracts`. In CI, pass none. Exit 5 if any contract was weakened, or with `--strict`
if any change could not be classified. An unknown revision, or git failing,
is an error (exit 3 or 4), never "no changes".

### `potoca mutate <contract> [--max N] [--min-score P]`

Mutation testing for the verification itself. Potoca generates mutants of
the target methods (swapped operators, deleted field writes, `++`/`--` swaps,
disabled branches), applies each through a Go overlay, and model checks the
contract against it. A mutant is *killed* when some property fails; reaching
`model.max_len` or the range of TLC's integers does not count. Exits 1 if the
score is below `--min-score`, 2 if no mutant could be judged (there is no
score then), and 4 if the unmodified code already breaks the contract.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Every property holds (`PROVEN`, `MODEL_CHECKED`, `BOUNDED_VERIFIED`, `PROPERTY_TESTED`), or `discover`/`suggest` completed |
| 1 | At least one property is `VIOLATED` (or, for `reproduce`, a counterexample reproduced and no replay was worse; for `mutate`, the score is too low) |
| 2 | No verdict for some property: `INCONCLUSIVE`, `UNSUPPORTED` or `TIMEOUT` (including `suggest` on a type outside today's subset, and `reproduce` when the code changed or a trace cannot be replayed) |
| 3 | Usage or configuration error: bad flags, invalid or unreadable contract (also in `verify`, `check` and `mutate`), unknown or ambiguous symbol, package directory that does not exist, existing draft file, refusing to verify a draft |
| 4 | Tool or internal error: Go, Java or TLC missing or failing, code that does not compile, a stored result that was changed, or a replay that disagrees with the model |
| 5 | A contract was weakened (`contracts diff`) |

With several contracts, the most severe code wins.

## Limits

| Limit | Default | Where |
|---|---|---|
| TLC timeout per run | 300 s, at most 3600 s in `potoca.toml` | `backends.tlc.timeout_seconds`, `--timeout` |
| TLC heap | 1024 MiB, at most 16384 MiB | `backends.tlc.heap_mb` |
| TLC workers | 1 (deterministic), at most 64 | `backends.tlc.workers` |
| Go frontend timeout | 180 s, at most 3600 s | `go.timeout_seconds` |
| Rust frontend timeout | 180 s, at most 3600 s | `rust.timeout_seconds` |
| Rust integer profile | `debug` | `rust.profile` (`debug` or `release`) |
| Execution (replay, conformance) timeout | 120 s, at most 3600 s | `execution.timeout_seconds` |
| Conformance samples | 200 sequences, at most 10,000 | `execution.conformance_samples` |
| Building the code for `--exec` | the execution timeout and 30 s more | fixed |
| Contract file and `potoca.toml` size | 1 MiB | fixed |
| Output of a child process, stored result | 64 MiB | fixed |
| Expression length / nesting | 4096 bytes / 64 levels | fixed |
| Values per parameter domain | 256 | fixed |
| Concurrent callers | 8 | fixed |

Every child process (Go, the frontend, Java) runs with a scrubbed
environment (`PATH`, `HOME`, locale, `GO*`, `JAVA_HOME`, temp and cache
variables only) and is killed, with every process it started, when it reaches
its timeout or writes too much output. A process that moves itself to another
process group is not killed, but Potoca does not wait for it.

Contracts and `potoca.toml` must be regular files, or links to one.

## Configuration: `potoca.toml`

```toml
version = 1

[paths]
contracts = [".potoca/contracts"]
output = ".potoca/out"

[execution]
conformance_samples = 200  # limits for --exec
timeout_seconds = 120

[backends.tlc]
timeout_seconds = 300
workers = 1
heap_mb = 1024
sandbox = "auto"           # auto | off | required (Linux: unshare -rn)

[go]
timeout_seconds = 180

[rust]
timeout_seconds = 180
profile = "debug"          # debug panics on overflow; release wraps
# frontend = "/path/to/potoca-rust-frontend"
```

`paths.output` must be a directory inside the project. Potoca writes and
deletes only there, does not follow symbolic links on the way, and replaces
only models it generated itself.

No setting makes Potoca run project code: that takes `--exec` or
`potoca reproduce`. `execution.allow`, which used to, is ignored; Potoca
prints a warning when it is `true`.

Schema: [`schemas/potoca.schema.json`](../schemas/potoca.schema.json).
Environment: `POTOCA_HOME`, `POTOCA_TLC_JAR`, `POTOCA_GO_FRONTEND`,
`POTOCA_RUST_FRONTEND`, `JAVA_HOME`, `NO_COLOR`.

The keys `go.frontend`, `rust.frontend`, `backends.tlc.java` and
`backends.tlc.jar` name programs to run (relative to the project).
`potoca.toml` belongs to the repository under analysis, so Potoca refuses to
run while one of them is set. Remove it and set the environment variable, or
pass `--trust-project-tools` for a repository you trust.

A Rust crate's `rust-toolchain.toml`, `rust-toolchain`, and Cargo
configuration that names a compiler, wrapper, runner or linker — including
`[env] RUSTC_WRAPPER`, linker `rustflags` and `include` — is treated the
same way: it is not used unless `--trust-project-tools` is passed. See
[rust-subset.md](rust-subset.md).

## CI usage

```sh
potoca tools install tlc        # cache $POTOCA_HOME between runs
potoca contracts diff --base origin/main
potoca verify --changed --format sarif > potoca.sarif
```

This never runs project code, also for pull requests from forks. Add `--exec`
where the code is trusted, to confirm counterexamples on it.

For `--changed` to reuse anything between runs, cache both `paths.output` and
`$POTOCA_HOME`, and keep `$POTOCA_HOME` outside the checkout. Do not let runs
of untrusted code write to a cache that trusted runs read.

## Stored results

`paths.output` is inside the analysed repository, which could ship a file that
looks like a passing result. So Potoca keeps receipts of the results it
writes in `$POTOCA_HOME/receipts`: a digest of the file and of its inputs
(ADR 0017).

- `--changed` reuses a result only if it has a receipt for the same inputs.
  Otherwise it says why and verifies again.
- `explain`, `report` and `reproduce` show a result without a receipt, for
  example one made on another machine, with a warning on stderr. Their exit
  code still follows the file: use `verify` as a gate, not `report`.
- When `$POTOCA_HOME` is inside the analysed repository, nothing is reused,
  because the repository could bring receipts too.

Receipts are deleted after 90 days. Deleting them only means verifying again.

Upload `potoca.sarif` to your code-scanning tool. Potoca sends nothing
anywhere itself.
