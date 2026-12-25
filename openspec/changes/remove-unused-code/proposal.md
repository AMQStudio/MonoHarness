# Change: Remove code that nothing in production runs

## Why

171 functions (2,157 lines) in the runtime crates have no production caller. Some are missing connections and belong to
other changes. The rest is code that tests keep alive: 112 functions, 1,344 lines, plus the tests that only test them.
Such tests are misleading, for example two tests prove environment handling on a plugin start path that production does
not use.

## What Changes

- Delete the 112 functions listed in `design.md`, the fields and types only they use, and the tests that only check them.
- A test that checks real behaviour through such a function is moved to the function production uses.
- Remove the role `settings` key: it can be configured, but nothing reads it.
- Connect two small ones: plugins with an on-demand activation event start when that event happens, and a sealed log
  file is verified when it is opened.

## Impact

- Spec: `slim-core-harness`. No effect on the wire, the event log or prompts.
- Breaking: a config with role `settings` is refused with a clear message. Record in `CHANGELOG.md`.
- Can be done in parallel by another worker. It touches many files lightly; merge before `runtime-simplification`.
- Functions that other changes connect are **not** touched here.
