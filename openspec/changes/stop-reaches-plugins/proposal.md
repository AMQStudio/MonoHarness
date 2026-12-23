# Stop reaches plugins

## Why
Pressing Stop ended the turn and the model call, but nothing told the plugins. A shell command kept
running and kept changing files. A request waiting for approval could still be approved afterwards.

## What Changes
- Stopping a turn settles each unfinished action of that turn once, as `canceled_by_core`.
- Gateway sends `action/cancel` to the body that runs the action and does not wait for the answer.
- Requests of that turn that wait for approval are withdrawn.
- A background job the turn was waiting for is offered to its body too. The body keeps a job that
  was started in the background on purpose.

- Stopping one conversation leaves the model calls of the soul's other conversations alone.
- What the client was shown of an ended turn is kept in the event log, so a stopped turn is still
  there after a reload, with its partial text and steps, and without an error.

Open: channels have no `/stop` yet, because a channel message carries no turn id.

## Impact
- Specs: `waist2-protocol`, `webui-first`
- Code: `crates/core` (turn cancel, turn view), `crates/gateway` (router, owner loop,
  model calls), `crates/valve`, `crates/web` (turn driver, history)
- Plugins: a body must read `action/cancel` while an action runs. `mono-workspace` needs its
  matching change; other bodies settle correctly but may finish their work in the background.
