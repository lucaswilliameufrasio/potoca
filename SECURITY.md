# Security policy

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub's "Report a
vulnerability" (Security → Advisories) on this repository. Do not open a
public issue. You should get an answer within a week.

Examples of what matters here:

- running code from an analysed repository without `--exec` or
  `potoca reproduce`;
- writing into an analysed repository;
- network access outside `potoca tools install`, or a way around the pinned
  TLC digest;
- a contract or source file that makes Potoca crash, hang beyond its
  timeouts, or exhaust memory despite the documented limits;
- **a false verdict**: a property reported as holding (`MODEL_CHECKED`,
  `BOUNDED_VERIFIED`, `PROVEN`) for code that violates it within the
  contract's assumptions. For a verification tool, this is a security bug.

## Threat model

The repository being analysed is untrusted. Potoca:

- parses contracts with size, nesting and domain limits; the expression
  language has no side effects or I/O;
- type-checks Go code with the local toolchain (`CGO_ENABLED=0`,
  `GOTOOLCHAIN=local`, scrubbed environment). `go list` reads `go.mod`, but no
  toolchain is downloaded and no cgo runs;
- type-checks Rust code with a pinned nightly used only by
  `potoca-rust-frontend`. A crate `rust-toolchain` file, Cargo keys that
  name a compiler, wrapper, runner or linker, `build.rs`, proc-macros and
  dependencies are refused unless the matching permission is given
  (`--trust-project-tools` or `--exec`). Const
  evaluation inside `rustc` can run a `const fn` and can panic or loop; it
  cannot perform I/O or start a program;
- takes the programs it runs (the Go frontend, Java, the TLC jar) from the
  user's environment, never from the repository's `potoca.toml`, unless
  `--trust-project-tools` is passed;
- writes only inside `paths.output`, which must be below the project's root,
  and deletes only models it generated there; symbolic links are refused and
  contract names cannot contain path separators;
- executes project code only when `--exec` or `potoca reproduce` is on the
  command line, always as a test built with `go test -c -overlay` in a
  temporary directory.
  Nothing in the repository can allow it: `execution.allow` in `potoca.toml`
  is ignored, with a warning (ADR 0016);
- does not trust results found in `paths.output`: `--changed` reuses only what
  has a receipt in Potoca's own data directory, outside the repository, and
  other commands warn about the rest (ADR 0017);
- reads contracts and `potoca.toml` only if they are regular files of at most
  1 MiB, and limits what `potoca.toml` can ask for;
- runs every subprocess with a scrubbed environment and limits on time and
  output, kills its process group at the end, and runs
  TLC without network access where Linux user namespaces exist
  (`backends.tlc.sandbox = "required"` makes that mandatory);
- downloads TLC only over HTTPS, from an unmodified copy in the Potoca
  releases, and verifies it against a SHA-256 compiled into Potoca (ADR 0018);
- sends nothing anywhere: no telemetry, no AI services.

Trusted: the Go toolchain, the JVM, TLC, `$POTOCA_HOME` and the machine Potoca
runs on. Code run with `--exec` has the rights of the user, so it can also
write receipts.

## Supported versions

Only the latest release receives fixes during the 0.x series.
