# 0017. Stored results need a receipt from outside the project

Date: 2026-12-27 · Status: Accepted

## Context

`potoca verify --changed` reused a stored result when the id in its file name
and in its content matched the current inputs. The file is in `paths.output`,
inside the analysed repository, and the id is a plain hash of public inputs.
Anyone who controls the repository could compute it and commit a file that
says `MODEL_CHECKED` for code that breaks its contract. The documentation told
users to leave out `--changed`; a false pass should not depend on that.

The id is also only 48 bits long. Two contracts with the same id can be found
in seconds, so a real result for one could stand for the other.

## Decision

- When Potoca stores a result, it writes a receipt to `$POTOCA_HOME/receipts`:
  a file named by the SHA-256 of the stored text, which contains the full
  SHA-256 of the inputs.
- `--changed` reuses a result only if its text has a receipt for exactly the
  current inputs. Otherwise Potoca says why and verifies again.
- `explain`, `report` and `reproduce` still accept results without a receipt,
  with a warning: showing a result from another machine is a legitimate use.
- Receipts do not count, and none are written, when `$POTOCA_HOME` is inside
  the project or any repository around it, so a submodule does not hide the
  outer one. A repository that contains the user's home directory (dotfiles
  under version control) is the user's own and does not matter.
- `receipts` must be a real directory, not a link, and only files named like
  receipts are deleted.
- A receipt that cannot be written does not fail the run. The next
  `--changed` says that there is no record and verifies again.
- Receipts older than 90 days are deleted.

## Alternatives

- **Sign results with a local key.** The same trust in `$POTOCA_HOME`, plus a
  secret to create, protect and rotate.
- **Move the results out of the project.** Simple, but it breaks the
  documented location that `report`, scripts and editors read.
- **Refuse results without a receipt everywhere.** It would block reading a
  result produced in CI.

## Consequences

- Results stored by 0.2.0 are verified again once.
- CI that caches only `paths.output` no longer reuses results; it must cache
  `$POTOCA_HOME` too, outside the checkout.
- Code run with `--exec` has the rights of the user and can write receipts.
  That is part of what `--exec` allows.
