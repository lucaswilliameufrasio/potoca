# 0007. Exact Go integers, INCONCLUSIVE outside TLC's range

Date: 2026-12-21 · Status: Accepted

## Context

Go integers are fixed-width two's-complement and wrap silently. TLC integers
are Java `int`s (verified: `IntValue.val` is `int`), and arithmetic outside
32 bits raises an evaluation error (message 2178). TLA+ `\div` and `%` floor,
while Go truncates.

## Decision

- Types of 16 bits or fewer: wrap exactly, `Wrap(x, lo, 2^n)`.
- 32- and 64-bit types: use TLC integers as they are. If a value leaves
  TLC's range, TLC stops, and the result is `INCONCLUSIVE` with the reason.
  It is never a wrong verdict.
- Unsigned types: a result that would go negative is an overflow
  (`NoOverflow`). It is clamped to keep exploring when the check is on, or
  reported as unrepresentable (`INCONCLUSIVE`) when the contract disables it.
- Division and remainder: `GoDiv`/`GoRem` (truncation, dividend sign). The
  frontend emits the division-by-zero and bounds-check panics before the
  operation.
- The contract language uses unbounded integers with checked evaluation.
- `==` and `!=` against an integer constant that TLA+ cannot write are exact.
  TLC holds every Java `int`, from -2147483648 to 2147483647. Measured on
  this checker: subtracting 1 from -2147483647 yields -2147483648, and
  subtracting 1 again overflows. TLA+ cannot write -2147483648, because the
  numeral 2147483648 does not fit. So `x == -2147483648` is written
  `x < -2147483647`, and `x != -2147483648` is written `x >= -2147483647`.
  That rewrite is exact because -2147483648 is the only held integer below
  -2147483647. A constant outside the held interval, such as `i64::MIN`, is
  unequal to every integer TLC can evaluate, so `==` folds to false and `!=`
  folds to true. The other operand is still evaluated, so a value that leaves
  the range stops the run as `INCONCLUSIVE` rather than wrapping. The
  constant is not written into the model. The same constant used as a value,
  not as one side of `==` or `!=`, stays `INCONCLUSIVE`. The IR keeps the
  comparison, so the reference interpreter still compares the constant
  exactly.

## Consequences

- Wrap-around bugs in narrow types are found exactly.
- Code that relies on 64-bit wrap-around cannot be verified by TLC.
  Bit-precise backends (Kani for Rust, an SMT encoding) are the plan for
  that.
