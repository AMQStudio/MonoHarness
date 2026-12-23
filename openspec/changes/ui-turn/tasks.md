# Tasks

## 1. Safety and truth (ship first, implemented in the agent-logic lane)
- [x] 1.1 Failing browser tests on the real binary: subject visible before approval; approved and denied actions listed; Stop is not an error; live equals reload
- [x] 1.2 `GET /api/approvals` returns `kind`, `label`, `subject` and `arguments` from the held action, separate from `human_prompt`
- [x] 1.3 Held actions emit a tool part with the final result; the turn resumes in the same message
- [x] 1.4 Cancelled turns persist as `interrupted` with their parts and no error
- [x] 1.5 Preview eligibility no longer depends on reasoning support; check why a reasoning model's text also arrives in one block

## 2. Labels
- [x] 2.1 `activity` and `subject` in capability manifests; kind sentences in EN and ID
- [x] 2.2 Update official plugin manifests in their repositories
- [x] 2.3 Architecture check: no capability id reaches rendered text

## 3. Presentation
- [x] 3.1 `Turn` module: status line, segment summary, step list, raw output
- [x] 3.2 Approval request joined to the composer; remove the banner and `ApprovalsDrawer`
- [x] 3.3 Failure card by cause; remove `managedErrors.ts` string mapping
- [x] 3.4 One polite live region: status changes, request opened, answer finished; no seconds
- [x] 3.5 Delete `ThinkingTimeline` and `TurnActivity`

## 4. Proof
- [x] 4.1 Turn-fold fixtures for approve, deny, stop, failure and background job
- [x] 4.2 Streaming measured in the browser: first text visible before the reply is complete
- [x] 4.3 axe, keyboard only, 390 px, light and dark, EN and ID
- [x] 4.4 `CHANGELOG.md`, `docs/`, MonoDocs EN and ID
