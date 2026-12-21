# noether

- Repository: https://github.com/pmocz/noether
- Looked at: commit `c6bc52c89749f5107ae57e8a95e802e6f0af290f`, 2026-12-20 12:46:23 -0500
- Describe context: `v0.2.0-23-gc6bc52c`
- Research date: 2026-12-21
- Tool executed: no

## Purpose

README: prove mathematical properties of JAX code through Lean 4 and Mathlib. `pyproject.toml` names the distribution `noether-jax` version `0.2.0`, status Alpha.

This is not a TLA+ tool and not a Go or Rust verifier. A search of the clone for Go, Rust, SMT, Z3, and cvc5 found no matches in the files searched during research.

## Input language

JAX or NumPy kernels, with properties declared by `@noether.prove(...)`.

## What it can actually check

Properties such as conservation, equivariance, and linearity, proved in Lean about Noether's model of the kernel. The README states that a checkmark is a theorem about the real-arithmetic idealization: floats are treated as real numbers, so rounding, overflow, and reduction order are outside the default theorem.

## Soundness and guarantees

Lean checks the generated obligations relative to Noether's IR and primitive model. The README says the primitive model is trusted and differentially tested by `noether validate`. This is not a proof of IEEE execution unless the optional rounded/error-bound properties are used, and the README says jitted XLA fusion is outside that model.

## Limitations

JAX/NumPy only. Alpha. `DESIGN.md` still says "Nothing implemented yet" while the tree contains an implementation; that header is stale.

## Maturity and maintenance

Created 2026-08-06 according to GitHub API reads during research. Active on 2026-12-20. Small contributor set.

## License

`LICENSE` and `pyproject.toml`: Apache-2.0. Compatible with Apache-2.0/MIT distribution.

## Runtime, platforms, offline

Python >= 3.10, JAX >= 0.6, NumPy, Lean `leanprover/lean4:v4.37.0` and Mathlib. CI workflow runs on `ubuntu-latest`. macOS and ARM64: **not verified**. First Mathlib fetch needs the network. Later checks can use a local cache.

## Integration options for Potoca

None as a backend. Potoca analyzes Go and Rust. noether analyzes numerical Python kernels.

## Evidence

- `README.md`, `DESIGN.md`, `LICENSE`, `pyproject.toml`
- `noether/__init__.py`, `noether/ir/from_jaxpr.py`
- `.github/workflows/noether.yml`
