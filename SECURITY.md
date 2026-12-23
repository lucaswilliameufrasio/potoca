# Security policy

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub's "Report a
vulnerability" (Security → Advisories) on this repository. Do not open a
public issue. You should get an answer within a week.

Examples of what matters here:

- running code from an analysed repository without `execution.allow`,
  `--exec` or `potoca reproduce`;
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
- takes the programs it runs (the Go frontend, Java, the TLC jar) from the
  user's environment, never from the repository's `potoca.toml`, unless
  `--trust-project-tools` is passed;
- writes only inside `paths.output`, which must be below the project's root,
  and deletes only models it generated there; symbolic links are refused and
  contract names cannot contain path separators;
- executes project code only when execution is explicitly allowed, always
  through `go test -overlay` in temporary directories. `execution.allow = true`
  in the repository's own `potoca.toml` counts as permission (ADR 0009): pass
  `--no-exec`, or use `potoca model-check`, on a repository you do not trust;
- runs every subprocess with a scrubbed environment and a timeout, and runs
  TLC without network access where Linux user namespaces exist
  (`backends.tlc.sandbox = "required"` makes that mandatory);
- downloads TLC only over HTTPS from the official release and verifies its
  SHA-256 before use;
- sends nothing anywhere: no telemetry, no AI services.

Trusted: the Go toolchain, the JVM, TLC and the machine Potoca runs on.

## Supported versions

Only the latest release receives fixes during the 0.x series.
