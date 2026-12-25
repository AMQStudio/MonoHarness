# Change: Turns that are calm, true and safe to approve

## Why

Observed on the real binary with a scripted provider and one live model:

- **Approvals hide the action.** The bar shows only a sentence written by the model. `rm -rf build` appeared as "May I clean up?"; the command was nowhere on screen.
- **Approved actions leave no record.** After approval, the command that ran is missing from the activity list; only later steps are listed. A denied action is not named either.
- **Stop reads as a failure.** Pressing Stop ends in a red "Provider error. Something went wrong." After a reload the turn has vanished and only the user's message remains.
- **Replies arrive in one block.** Models not marked as reasoning get no draft stream at all. With a live reasoning model, 1,900 characters appeared at once after 11 seconds.
- **Approval duplicates the turn.** The first message stays on "Awaiting approval" with a running clock, and a second copy of the same text appears below.
- **Reload loses work.** The activity line and the changed-files card are gone after a reload.
- **Cryptic wording.** `workspace.read Failed`, `1 ✓ · 1 ✕`, "Provider error" for every cause, and two status lines with different timers.

## What Changes

- **One status line** while working: brand symbol, what is happening, elapsed time. One summary line when finished; steps one click away; raw output one click further.
- **Step sentences from manifest data**: capability `activity` text in each language with one `subject` argument, and a generic sentence per `kind` when a plugin gives none. Capability ids never reach the page.
- **Host-written approvals**: title from the action kind, the exact subject always visible, and the model's reason marked as the model's words.
- Every held action becomes a step with its result: ran, didn't work, not allowed, or expired.
- **Failure text by cause** with the next step; retrying keeps finished work.
- **Stop is a normal ending** and says what had been changed.
- **All models stream** when the provider supports it.
- A turn resumes in the same message after an approval, question or background job.

**BREAKING**: capability manifest `label` gains `activity` and `subject`; `CapabilityUiMeta.activity_label_i18n` and `completed_label_i18n` are removed. Kit exports `ContinuumLoader`, `SourcePills`, `useElapsedSeconds` and `ApprovalsDrawer` are removed.

## Impact

- Code: `crates/gateway` (preview eligibility, capability metadata), `crates/web` (approval route, turn events), `web/src/kit/{TurnActivity,ThinkingTimeline,MessageItem}.tsx`, `managedErrors.ts`, `Drawers.tsx`.
- `TurnActivity` (530) and `ThinkingTimeline` (477) merge into one `Turn` module; `ApprovalsDrawer` is deleted.
- Expected size: about −1,250 +700 lines in `web/src`, +180 in Rust.
- Builds on `unify-turn-event-parts`, which stays the only event contract.
- MonoSaaS imports `ApprovalsDrawer` and must drop it.
