## Decisions

- Bind execution to the initiating event, soul, place and audience. Correlate tool action, question, approval and job IDs. A fresh bounded ContextPlan on each wake uses only visible facts and receipts. Keep ongoing work separate from longer-lived WorkingMemoryState. Preserve HardForget, Valve and replay semantics.
- Distinguish opening, progress and final speech by role. Withhold provisional claims before dependent actions settle. Accept at most one opening. A successful turn requires a final chat.speak after required output verification and delivery. Park waiting turns without consuming inference cycles. Three consecutive non-progress steps trigger a bounded alternative and at most two recoveries.
- One ordered, idempotent projection feeds live SSE and persisted history. A result updates the original row. Old traces remain readable. Public summaries and safe tool details are distinct from private model state. Capability metadata and confirmed artifact/file references drive cards.
- Keep the global approval banner and a single actionable approval surface. A signed decision wakes its canonical action. Questions use native interaction cards, distinct from approval. Restarts must not silently repeat external side effects.

## Verification

Replay interleaved and duplicate receipts, denial, missing output, cancellation, hard forget, concurrent places, reload and a mixed-output request. Run UTC kit tests, full CI, and a real compiled production-parity browser audit.
