# 0019. TypeScript: classes whose methods race across `await`

Date: 2027-01-02 · Status: Rejected

Nothing here is implemented. The proposal was to start with one kind of bug,
and to stop if the first step did not work on real code. It did not: see
[Result](#result). The rest of this page is the proposal as it was written.

## Result

The count of accepted classes decides, and it does not need the translation,
so it was done first. A script with the TypeScript 7.1 API looked for classes
with a method that writes a field after an `await`, and compared each of those
methods with the subset below. A class counted as accepted if one such method
was, not all of them.

| | Classes |
|---|---|
| Found, without copies (the text search below said 99) | 75 |
| Accepted as proposed | 0 |
| Accepted with any one more feature | 1 |
| The same, if types the script could not resolve are taken as fine | 2 |
| Needed to go on (20 of 99, so 15 of 75) | 15 |

The class in this page was accepted, as a control. What refuses the others is
ordinary code: object values (68 classes), `try` (64), calls to outside code
that are not awaited (55), `null` and `undefined` (46). Most of these classes
keep what an API returned, and few count something. `Map`, the feature that
was expected to help, is used in 18 and is enough for none.

So Potoca does not support TypeScript. For it,
[TLA-ts](https://tla-ts.com/docs.md) covers much more.

The translation and its conformance tests were not written, and the script did
not load the configuration or the dependencies of each project.

**What could reopen this.** A different design, where a value that Potoca does
not understand may be anything. By the same count, at most 38 of the 75
classes would pass with that and `try`. It would report bugs that cannot
happen, and how many is not known.

## Context

JavaScript runs one piece of code at a time, until the next `await`. Anything
may run there, so this class sells one seat twice and has no type error:

```ts
export class Seats {
  left = 1;
  constructor(private readonly save: () => Promise<void>) {}
  async buy(): Promise<boolean> {
    if (this.left < 1) return false;
    await this.save();
    this.left -= 1; // two callers get here
    return true;
  }
}
```

Two calls in `Promise.all` left `-1` seats on Node 26.14.

**How common it is.** A text search over the TypeScript projects of the author
found 429 classes that change their own fields. In 99 of them (23%) a field is
written somewhere after an `await`. That is where the bug can be, not a count
of bugs, and the search is approximate.

**Other tools**, from their documentation on 2027-01-02:

| | [TLA-ts](https://tla-ts.com/docs.md) | [LemmaScript](https://docs.lemmascript.org/subset/) |
|---|---|---|
| Method | Translates TypeScript to TLA+ and explores states | Proves annotated functions with Dafny or Lean |
| Covers | Much more TypeScript than this proposal, also React | Functions, collections and unions |
| `await` | An exported `async` function is [one step](https://tla-ts.com/docs/separate-models.md#async-functions). To find a race, split it by hand, or check a directory with a stand-in for each request | Refused |
| Licence | MIT with an added restriction | MIT |

For state machines without `await`, TLA-ts is ahead and Potoca has little to
add. Finding a race inside an unmodified class is what is left open.

## Experiments

- **Reading the code.** `typescript` 7.1.2 has a stable API. For a class like
  the one above, `typescript/sync` gave the syntax tree and the types of the
  fields, parameters and expressions tried, including a `#private` field and
  literal unions. The frontend would build the control flow itself.
- **The model.** Code that runs until the next `await` behaves like code that
  holds a lock and lets go of it at each `await`. The same class written in Go
  that way, with Potoca 0.2.2 and two callers, was `VIOLATED` with both calls
  in the trace. With the seat taken before the `await` it was
  `MODEL_CHECKED`, in 75 states. The IR needed no new instruction for this.
- **Order of evaluation.** `this.n += await io()` reads `this.n` before it
  waits: two calls that add 5 leave 5, not 10. The translation has to keep
  such details, and conformance tests have to cover them.

## Proposal

A frontend in TypeScript, `frontends/typescript`, that emits the existing IR.

**First version accepts:** an exported class; fields that are integers,
booleans or unions of string literals; methods with `if`, `while`, integer
`for`, `return`, `throw`, calls to other methods of the class, and `await`.

**What an `await` means:**

- Other calls may run there, in any order.
- The awaited value comes from a function outside the class. The contract
  lists the results to try. Without that, the method is refused.
- It may also fail. The contract has to say so to leave that out.
- Awaiting a method of the same class is refused at first: JavaScript fixes
  that order, and trying every order would report races that cannot happen.

**Numbers.** A `number` is a float. The frontend accepts integer literals,
`+`, `-`, `*`, comparisons and `Math.floor` or `Math.trunc` of a division, and
refuses `/` alone, fractions, `NaN` and bit operations. TLC stops past 32
bits, far below 2^53, where floats stop being exact.

**Types are not trusted.** A `number` parameter takes only the values in the
contract, and `any`, `as` and `!` on a modelled value are refused. The
declared type of a field does not prove that it holds an integer.

**Refused with a diagnostic:** `Map`, `Set`, arrays, objects, closures,
getters, inheritance, decorators, `Promise.all` inside a method, timers, and
code outside the class that writes its fields.

**Running code** stays behind `--exec`. Conformance compares the model with
the real class on Node, and controls when each awaited call finishes.

## Plan

1. **Experiment, not released.** Translate the class above and its fix.
   Conformance has to agree with Node. Then run `check` on the 99 classes and
   count how many are accepted, and what refuses the others.
2. **Decide with that number.** Go on only if at least 20 of the 99 are
   accepted, or would be with one more feature. `Map` is the likely one: more
   than a third of the classes that change state use `Map` or `Set`.
3. **First release, experimental**, with documentation of the subset and the
   same independent review as the Rust frontend.

The Rust and Go frontends have about 9,800 and 7,600 lines. This one would be
smaller at first, but it has the same duty: a wrong model that says "verified"
is worse than no support.

## Alternatives

- **Do nothing and point to TLA-ts.** Reasonable, and the outcome if step 2
  fails. It leaves out races in unmodified classes.
- **Generate input for TLA-ts.** The project is two months old and changes
  daily, and Potoca would depend on another checker.
- **Support functions and reducers first.** Easier, but TLA-ts already does
  that.
- **Read the JavaScript that `tsc` emits.** One language instead of two, but
  it loses the types, which say which fields can be modelled.

## Consequences

- Users need Node and TypeScript 7.1 or later for this frontend. Projects on
  older versions may fail to load, which step 1 also measures.
- The contract format gains the results of awaited calls. Go and Rust
  contracts do not change.
- Swift and Kotlin also suspend, at `await` or in coroutines, but they can run
  in parallel, so this model does not carry over as it is.
