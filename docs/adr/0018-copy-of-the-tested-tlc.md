# 0018. Potoca publishes a copy of the TLC build it was tested with

Date: 2026-12-27 · Status: Accepted · Supersedes part of 0002 and 0004

## Context

Potoca accepts one exact `tla2tools.jar`, by SHA-256. It was downloaded from
the `v1.8.0` release of the TLA+ project, but that project replaces the file
in that release with new builds. On 2026-12-27 it did, and every new
installation of Potoca failed with a digest mismatch. No other official
address has the tested build. The last release that is not replaced, 1.7.4,
cannot write traces as JSON, which Potoca needs.

## Decision

- Publish the tested file, unmodified, in a release of this repository named
  after its revision (`tlc-1.8.0-7c00e6c`), and download it from there.
- The digest compiled into Potoca does not change and stays the only reason to
  trust the file.
- Publish with it `TLC-NOTICES.txt` (kept here as
  `licenses/tlc-third-party.txt`) and the sources of the EPL-2.0 components,
  Jakarta Mail and Eclipse LSP4J.
- The archives of Potoca still do not contain TLC.

## Alternatives

- **Pin the new file.** It breaks again at the next replacement.
- **Accept any file from the official release.** Verdicts would depend on a
  checker that was not tested, and the digest check would be gone.
- **Put TLC in the archives of Potoca.** Each one would be 4.5 MB larger, also
  for people who already have TLC.

## Consequences

- Potoca now distributes TLC and has to keep its notices and sources available.
- Never replace or delete a `tlc-*` release: published versions depend on it.
- Fixes in TLC arrive only when Potoca changes the pin. To do that, publish a
  new `tlc-*` release, review the libraries in the new jar and its notices,
  change the address and digest in `potoca-tlaplus`, and run the golden and
  end-to-end tests.
