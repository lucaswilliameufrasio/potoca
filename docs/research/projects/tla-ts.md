# tla-ts

- Repository: https://github.com/aidenybai/tla-ts
- Looked at: commit `e5a55b38a96adcdbeabd9a70614386271e31a582`, 2026-12-21 07:12:09 -0800
- Package version in clone: `tla` `0.0.24`
- Research date: 2026-12-21
- Checker executed: no

## Purpose

README: "Formally verify TypeScript code with TLA+." The same README says tla-ts transpiles TypeScript/JavaScript into TLA+ and uses "a 1:1 reimplementation of TLC/TLAPM in TypeScript".

For Potoca, the relevant input is an already generated `.tla` file, not the TypeScript front end.

## Input language

CLI forms documented in `packages/website/docs/cli.md`:

- `tla <file.ts>` transpiles and checks TypeScript or JavaScript.
- `tla <Spec.tla>` checks a TLA+ spec and reads `Spec.cfg`.
- `tla tlapm <Module.tla>` proves a module. Changelog for 0.0.14 says `tla-ts prove` no longer runs tlapm from `PATH` and reports that tla-ts has no tlapm backend. The website docs still describe a TypeScript port of tlapm. Those two statements should be re-checked against the pinned version before Potoca relies on proving. **Current prove behavior on this HEAD was not executed.**

## What it can actually check

- TLA+ specs: invariants, deadlock unless `-deadlock`, temporal properties, TLC-like options. Docs say it prints TLC-style state counts.
- TypeScript: exported state-changing functions are actions; exported boolean functions are checks. Search is exhaustive only inside the bounds in `types-and-bounds.md`. A `number` parameter is the integers from -3 to 3. A bug outside those bounds is not found (`limits.md`).
- Deadlock on a TypeScript file is reported only with `-checkDeadlock` (`cli.md`).

## TLC compatibility

Documented intent, `packages/website/docs/tlc-compatibility.md`:

- Same `.cfg` and TLC command-line options.
- Output aims to match TLC, SANY, and tlapm.
- Intentional differences are marked `// Deviation from <tool>:`. The project rule is to match the reference and not copy its bugs. Any other difference is treated as a tla-ts bug.
- The compatibility page's table says a grep of `packages/tla-ts/src` prints 270 deviation lines.
- At clone HEAD, `rg -c "Deviation from" packages/tla-ts/src` summed to **311** lines. The docs table is stale relative to this commit.

Conformance, from the same page and clone scripts cited in research notes:

- Suites compare tla-ts with recorded TLC results.
- The TLC oracle jar used by the conformance harness is tlaplus revision `40a7882d69f4d99c29b431d53345417a17812625`, dated 2026-11-28. That is not the Potoca TLC pin `v1.8.0` / `7c00e6c4`.
- README benchmarks claim equal distinct-state counts against TLC on the timed models. Those runs were **not** repeated.

Open issues fetched during research still report mismatches, including CommunityModules Java overrides (#2335), VIEW, liveness traces, and SYMMETRY. Issue text is untrusted; the existence of open mismatch reports is the relevant fact.

Integer implementation in tla-ts copies TLC's 32-bit bounds: research notes cite `MAXIMUM_INTEGER = 2147483647` and `MINIMUM_INTEGER = -2147483648` in the checker sources.

Whether a Potoca-generated TLA+ module is accepted: **not verified**. No spec was run.

## Does it run without Node? Can it be bundled?

No documented path runs the published checker without a JavaScript runtime.

- `packages/tla-ts/src/cli.ts` starts with `#!/usr/bin/env node` and imports `node:module`, `node:path`, and `node:v8`.
- `packages/website/docs/installation.md`: "You need Node.js and npm." The package has no `engines` field. Docs output is from Node 26.5.1. The repository pins Node 26 in `.node-version`.
- `compile()` is documented as Node-only.
- Published files are `dist`, `ecmascript`, `src`, and package metadata. The runtime dependency is `@typescript/typescript6`.
- No install document describes a single native binary, `bun compile` output, or a WASM build of the checker. Mentions of WebAssembly in the tree are about modeling JavaScript, not shipping tla-ts.
- `AGENTS.md` says the project bundles with Bun and runs with Node, and that provers and conformance should not run under Bun. Whether the published CLI checks a `.tla` file under Bun: **not verified**.

A Rust Potoca CLI would spawn Node, or embed a JavaScript runtime. Embedding was not demonstrated by the project docs.

## Soundness and limitations

- Introduction docs call the product an early research preview.
- TypeScript passes are bounded. Skipped exports can still exit 0 if another export remains.
- TLA+ checking still has finite-state, `-maxSetSize`, 32-bit integer, and fingerprint limits.
- Intentional deviations mean a tla-ts verdict can differ from TLC on purpose. If Potoca's claim is "TLC accepted this", TLC remains the reference.
- No independent soundness audit was found.

## Maturity and maintenance

- Repository created 2026-10-26.
- Version 0.0.24, tag published 2026-12-20.
- GitHub contributors API during research listed `aidenybai` and `github-actions[bot]` only.
- Open issues and pull requests were numerous on 2026-12-21. Exact counts move daily.
- Bus factor on the public contributor list is 1.

## License

Root `LICENSE` at this commit is MIT text followed by:

```text
Our only modification is that the following uses require prior written
permission from the copyright holder. To request permission, contact
aiden@million.dev.

1. Using the Software, its source code, or any derivative works thereof, in
   whole or in part, as training, fine-tuning, or evaluation data, or as input
   to any automated pipeline for training or improving any machine learning
   model or AI system.

2. Selling the Software, or offering it to third parties as a paid, hosted, or
   managed product or service (including any commercial API or SaaS offering)
   whose value derives entirely or substantially from the Software.
```

`packages/tla-ts/package.json` says `"license": "MIT"`. `prepack` copies the root LICENSE into the package. npm metadata fetched during research still said MIT. The published tarball LICENSE fetched during research contained the extra clauses. GitHub classified the repository license as Other / NOASSERTION.

Research notes record that tag `tla@0.0.22` still had unrestricted MIT text, and that commit `bd55a90c722ad8572dc0658060b2cf14dc6f0ac3` on 2026-12-18 changed only `LICENSE`. Those history facts came from GitHub API reads during research.

Compatibility assessment, not legal advice:

- The current LICENSE is not the OSI MIT license, because it withholds grants that MIT and Apache-2.0 give.
- Redistributing current tla-ts inside Potoca would ship those extra terms. Relicensing tla-ts as Apache-2.0 or MIT would contradict the LICENSE file.
- Clause 2 matters if a Potoca offering is a paid hosted service whose value derives substantially from tla-ts. Whether a specific offering meets that test is a legal judgment and was **not** decided here.
- Clause 1 matters for any ML training or evaluation pipeline that uses tla-ts.

## Platforms and offline

- Docs show a Darwin arm64 run. CI workflow uses `ubuntu-latest`.
- Execution on Linux ARM64, Linux AMD64, macOS ARM64, and macOS AMD64: **not verified**.
- After Node and the package are local, the docs do not describe a network requirement for checking. A full source audit for network I/O was **not** done.
- `npx tla` without a cache needs the npm registry.

## Integration options for Potoca

1. Emit `.tla` + `.cfg` from the typed IR.
2. If the license decision allows it, spawn `node <vendored>/dist/cli.js Spec.tla -config Spec.cfg -workers 1 -tool -noGenerateSpecTE`.
3. Parse exit codes. Docs list TLC-like codes, including 12 for invariant violation.
4. Compare the verdict with official TLC. Do not treat tla-ts as the reference.
5. Do not use the TypeScript transpiler for Go or Rust.

Library functions `check`, `parseModule`, and `parseConfig` exist, but calling them from Rust still needs a Node process or an embedded runtime.

## Evidence

- `LICENSE`, `README.md`, `AGENTS.md`, `.node-version`
- `packages/tla-ts/package.json`, `packages/tla-ts/src/cli.ts`
- `packages/website/docs/tlc-compatibility.md`, `limits.md`, `installation.md`, `cli.md`, `introduction.md`
- https://github.com/aidenybai/tla-ts
- https://registry.npmjs.org/tla/latest (fetched during research)
