# 0020. Time is counted in steps of a clock

Date: 2027-01-02 · Status: Accepted

## Context

Expiry, rate limits and sessions are where state types of real Go code use
`time.Time` and `time.Duration`. Potoca refused both. A nanosecond count does
not fit TLC's 32-bit integers, and `time.Now` has no finite set of results.

## Decision

- The IR has instants (`time`) and durations (`duration`) with exact
  nanoseconds. Instant 0 is 2000-01-01 UTC, where the clock of a
  `testing/synctest` bubble starts. Contracts call it `start`.
- A contract whose actions call `time.Now` declares `model.clock` with a
  `step` and an `until`. Each reading is any whole step from the previous
  reading to `until`, so time can pass between any two readings, also inside
  a call. Results are at most `BOUNDED_VERIFIED`.
- The TLA+ model counts in steps. Without a clock, the unit is the greatest
  common divisor of every duration in the code and the contract. A constant
  that is not a whole number of steps is an error before TLC runs, and a
  computed value that is not one is `INCONCLUSIVE`.
- Go's zero time is 2000 years from `start`, and `Time.Sub` saturates between
  them. The model keeps the two apart and saturates too. Any operation on a
  saturated duration other than a comparison or a copy is `INCONCLUSIVE`.
- A duration is not an integer. Operations that show its nanoseconds, such as
  `int64(d)`, are refused. `==` on `time.Time` is refused because it also
  compares the time zone and the monotonic clock.
- The conformance test and the replay run in a `testing/synctest` bubble, with
  the clock standing still during a call. A violation that needs time to pass
  during a call is reported on the model only.

## Consequences

Instants between steps and after `until` are not explored, and results say so.
The wall clock is assumed never to go back. Timers, tickers, `time.Sleep`,
calendar dates, formatting and Unix times stay unsupported.
