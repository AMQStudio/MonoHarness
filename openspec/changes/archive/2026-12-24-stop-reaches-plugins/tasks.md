# Tasks

- [x] 1. Prove on real binaries that a command survives Stop
- [x] 2. Core settles the unfinished actions of a cancelled turn and asks for their cancel
- [x] 3. Gateway sends `action/cancel`, ignores late receipts, never sends an action cancelled before dispatch
- [x] 4. Withdraw held requests of the turn
- [x] 5. `mono-workspace` ends the running command and its children, keeps `bg: true` jobs
- [x] 6. Docs and changelog
- [x] 7. Stop only the stopped conversation's model call
- [x] 8. Keep the shown turn in the event log; one assistant message per turn after a reload, also after Regenerate
