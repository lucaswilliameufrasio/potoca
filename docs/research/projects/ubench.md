# ubench

- Repository: https://github.com/uditgoenka/ubench
- Looked at: commit `150b5b5b91c47c69bc64c2bf40ef3013ce71efdc`, 2026-12-05 20:46:13 +0530, tag `v0.1.07`
- Research date: 2026-12-21
- Scripts executed: no. `install.sh` and README install commands were not run.

## Purpose

README: five agent skills for Claude Code and Codex that plan, build, hunt bugs, convert architecture, and audit security. "A script owns every number. The agent never grades its own work."

This is not a program verifier. "Proof" in this repository means a locked command, exit code, and score.

## Input language

Skill instructions and project files. The shipped scripts need Python 3 and git.

## What it can actually check

The skills tell an agent to run property tests, mutation tests, and TLA+ model checks. `skills/ubench-build/references/formal-checks.md` says to run `npx everystate <Flow>.tla`. The model checker is everystate, not ubench.

`skills/ubench-plan/scripts/machine.py` can check holes in a markdown state table and write a TLA+ starter model. The generated comment says the starter is not to be trusted until data and a second actor are added.

## Soundness and guarantees

None as a verifier. A successful script means that command succeeded.

## Limitations

Out of scope as a Potoca backend. The formal-checks reference tells the agent to install missing tools without asking. That behavior was not executed.

## Maturity and maintenance

Version 0.1.07. Repository created 2026-12-01 according to GitHub API reads during research. Last push 2026-12-05. GitHub description text still said four skills when fetched; the clone contains five `SKILL.md` files.

## License

`LICENSE` is Apache-2.0. `NOTICE` repeats that license. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

Python 3 and git for the shipped scripts. OS matrix: **not verified**. Core scripts can run offline. Skill phases that install packages are not offline.

## Integration options for Potoca

None as a backend. At most, a person could use the skill workflow around a Potoca repository. That is process advice, not an engine.

## Evidence

- `README.md`, `LICENSE`, `NOTICE`, `install.sh`
- `skills/ubench-plan/scripts/machine.py`
- `skills/ubench-build/SKILL.md`
- `skills/ubench-build/references/formal-checks.md`
- `skills/*/SKILL.md`
