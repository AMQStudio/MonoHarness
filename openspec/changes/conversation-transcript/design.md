# Design

## Layout

| Part | Content | Changes |
|---|---|---|
| Stable | instructions, soul, tools, on-demand index | when settings change |
| Transcript | summary (if any), then visible messages, tool calls and results of the place, oldest first | append only |
| Now | time, runtime, progress note, recalled items not in the transcript, triggers | every step |

Provider messages keep their natural roles, so a tool result stays next to its call. The "now" part is always last and
is not kept in the transcript. Recalled items that the model used are already referenced by `used_ids` in the log.

Privacy does not change: each item is checked with `VisibleScope::allows`. If the audience of a place grows, items
the new audience may not see are left out, and the transcript starts again from there. A changed prefix is right in
that case.

## Tool results

Results over 4,096 bytes are already stored aside with a head, a tail and a pointer. Results are not trimmed again
later, because that would rewrite old messages.

## Compaction

- Starts when the last measured prompt is above 80% of the route's `context_window`, or when the provider rejects
  the request as too long. Unknown window: only the second rule applies.
- Summarises everything before the last turns. Kept word for word: the current turn, and the newest user messages up
  to 20,000 tokens (Codex uses the same number).
- The summary has fixed headings: goal, decisions, facts with event ids, files and artifacts, open work.
- It is one event `context.compacted {through_seq, summary}` with the audience of its sources. The log keeps everything,
  recall can still find it, and hard forget of a source removes the summary.
- It runs with the soul's own model at the end of a step, before the next request. A failed summary leaves the
  transcript unchanged; if the request then does not fit, the oldest turns are left out and the prompt says so.

Preparing the summary in advance (as Codex and OpenCode do) is left out until measured waiting time shows a need.

## Expected effect

Within one conversation, everything up to the last step is a byte-identical prefix of the next request. The live check
records the provider's cached tokens; it is not a guarantee, because caching belongs to the provider.
