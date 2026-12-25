# The Mono agent loop: findings and decision

Date: 2026-12-23. MonoHarness commit f55a9269. No production code was changed.

## Decision in short

**One loop, one Mono, and short-lived workers when a side task needs its own context.** Chat, coding and proactive work
use the same loop. They differ only in context and in the tools that are available. The user never picks a mode.

Our loop has the right shape. Its problems are different ones:

1. Some protections are written and tested, but not connected.
2. A restart silently ends a running turn.
3. "Hello" costs 12,355 prompt tokens. About 4,100 are enough with the same visible behaviour in a first trial.
4. Work per turn grows with the whole history.
5. The loop notices that it is stuck, but does not tell the model.

So the plan is mostly connecting, removing and moving, not adding.

## 1. One turn today

| Step | Code | Role | Judgement |
|---|---|---|---|
| Message arrives | web `chat_handler`, or plugin through `waist2` | adapter | Web and other channels behave differently |
| Owner task takes it | gateway `run_core_owner_task`, `process_one` | kernel | Good: one queue, one consumer |
| Core records and gates it | core `turn/inbound.rs` | kernel | A message for a running turn is recorded and then ignored |
| Context is built | core `turn/context_emit.rs` | kernel | Reads the whole log; grows without limit |
| Plan refreshed while waiting | gateway `refresh_coalesced_plan` | duplicate | Second copy of the core's logic (181 lines) |
| Request rendered and sent | gateway `prepare_request_with_route`, reason `render.rs` | kernel | Tools described twice, order changes per message |
| Reply checked | gateway `provider/speak_only.rs` | policy | Word lists in two languages, against our own rule |
| Acts handled | core `handle_model_result_input` | kernel | One function of 1,502 lines |
| Guardrails | valve, action door | kernel | Good core; several inputs are never filled |
| Tools run | gateway `dispatch_step_effects` | kernel | Parallel here, serial inside the plugin SDK |
| Results joined, next step | core `turn/logical.rs` `settle`, `recover` | kernel | Good join, but only for web turns |
| Live view | web `turn_driver.rs` | adapter | Reads the whole log every 100 ms while tools run |

Already present and kept: stall detection, repeated-refusal detection, failure brake, joining several tools, waiting for
approval, question and background work, `TaskReport`, commitment book, skill index, spill-over of large results.

### What the probes showed

Throwaway programs on the real core and gateway, scripted model, fresh data.

| Question | Result |
|---|---|
| Restart while one of two tools runs | Still "in flight" after recovery and 20 simulated minutes. No wake, no failure |
| Restart during a model call | The same; the only marker is `turn.started` |
| Message for the running turn while a tool runs | No effect; the next prompt does not contain it |
| Message during the last step | Turn completes, message never answered |
| Tool that keeps failing | Nine model steps. No prompt said what was wrong. Refusals from the sixth step, then the turn failed |
| Same successful call 40 times | No notice, no brake; the spec promises a brake at three |
| Three tools of 1 s in one step | 1.0 s when the plugin answers concurrently, 3.0 s when it answers one at a time, as the plugin SDK does |
| The same without a turn id (as on messaging channels) | Two or three replies instead of one |
| First message through the gateway | Waits 2.5 s for more messages before the model is asked (`burst_debounce_ms`). The web chat run did not show this wait |
| Private owner turn speaks into a room with a guest | Delivered without an approval, although the action was labelled for owner and soul only |

### Protections without a connection

- **Speaking into another room.** Guardrails should refuse it when the context is private or untrusted. The value they
  need (`active_context_audience`) is never set. A probe with
  production-built Guardrails delivered such a message in a trusted turn. The untrusted case follows from the code, but the probe
  was cut off before it ran; it is the first test in `guardrail-wires`.
- **Plugin hooks that deny an action** are documented and parsed, but never called.
- **Account linking.** With the default setting, private items from before the link should stay hidden from the new
  account. The function that decides this is only used by a test. Found by reading; not reproduced end to end.
- **Proactive limits.** No message is ever marked as proactive, so quiet hours, the daily cap and digests have no effect.
- **Tool risk** is guessed from English words in the tool's name.
- **Learning.** The results of learned procedures are never recorded.

Stop reaching the plugin is being fixed in another task. That fix needs one more step in `mono-sdk`: `run_stdio` handles
one request at a time, so a cancel waits until the running call has finished.

## 2. Measurements

Machine: 7.4 GB laptop under WSL2, other work running. Core numbers: optimised build, synthetic log, 20 chats. They show
growth, not exact production times.

**Core time for one turn with two tools, without the model**

| Events in the log | Web turn | Other channel | Context text for the soul's own past |
|---|---|---|---|
| 1,000 | 35 ms | 20 ms | – |
| 10,000 | 300 ms | 159 ms | 32 KB |
| 100,000 | 5,523 ms | 2,905 ms | 323 KB |
| 10,000 in one chat | 853 ms | – | 646 KB |

One turn scans the log seven times. Steps without a scan take 1–2 ms. Opening a log with 100,000 events takes 7.9 s.
In addition each open browser tab reads the whole log every 400 ms per soul, even when idle.

**"Hello" with the real program and live model** (`deepseek-v4.1-flash-1214`, effort high, no plugins, fresh home)

| | Prompt tokens | Time to first text |
|---|---|---|
| Mono, first message | 12,355 | 4.2 s, of which about 0.02 s before the request left |
| Mono, second message | 12,902, **0 from cache** | 3.8 s |
| Same words directly to the model | 128 | 2.9 s and 3.4 s for the whole answer |

Mono makes one blocking model call. A second one writes the chat title in the background; its first try was rejected
with status 400 in the one run made, so it ran twice.

**Where the tokens go** (same request, changed step by step, one try each)

| Request | Prompt tokens |
|---|---|
| As sent | 12,355 |
| Without the text copy of the tool list | 10,275 |
| Also without repeated envelope fields in every tool | 5,331 |
| Also with administration tools listed by name only | 4,121 |

Time differences between these variants (3.7–5.1 s) are smaller than the noise between single calls. The gain that is certain
is tokens. Two consecutive messages had the same 15 tools in a different order, because tools are ranked per message.
Tools come first in the request, which fits the provider's report of 0 cached tokens. An identical request had 12,032.

**Targets.** Greeting: at most 4,500 prompt tokens on this model, one blocking call, no worker or plan text in the prompt.
Core time: at most 15 ms per turn at any log size. Idle tab: no log reads.

## 3. How others do it

Read in source (shallow clones, now deleted), except Claude Code (public documentation only). Patterns only, no code copied.
Commits: Codex d6c6f22, OpenCode 08945ec, Pi 7fd9cc8, Goose 5e5728c, Hermes fefaa46, DeepSeek Harness 9e7a095.

| Topic | Codex | OpenCode | Pi | Hermes | Mono today |
|---|---|---|---|---|---|
| Stop when | no tool call and no waiting input | same | same | – | no tool call |
| Input during a turn | next step | "steer" next step, "queue" after | same two kinds | attached to the tool results | ignored or after the turn |
| Parallel tools | reads share, writes alone | one fiber per call | default, a tool can ask for serial | by path overlap | gateway yes, plugins no |
| Compaction | near the window; keeps 20,000 tokens of user messages | near the window, prepared early | near the window | – | none set |
| Stuck | – | – | – | notice after 3 identical calls | noticed, not told |
| Check before the end | stop hooks can continue | last step without tools | hook | nudge for code changes, off by default | word lists |
| Subagents | own context, depth and number limited | background, depth 2 | – | up to 10, result up to 24,000 characters | only between named souls, owner only |
| After a restart | – | restores held jobs | – | does not repeat calls that may have run | turn is lost |

– means: not found or not examined.

Findings the design relies on:

- **Codex.** `session/turn.rs run_turn` continues while the model or waiting input needs it. `tools/parallel.rs` uses one
  read/write lock. `compact.rs` keeps recent user messages (`COMPACT_USER_MESSAGE_MAX_TOKENS`). `agent/registry.rs
  exceeds_thread_spawn_depth_limit` and `agent/control/execution.rs AgentExecutionLimiter` bound subagents;
  `completion.rs notify_parent_of_terminal_turn` sends the result back as a message.
- **OpenCode.** `session/inbox.ts` separates steering from queueing. `tool/plugin/subagent.ts` starts subagents in the background and
  tells the model not to poll. `subagent-completion.ts` returns the result as a message. `subagent-job.ts rehydrate` restores
  jobs. `tool-output.ts` cuts results at 2,000 lines or 50 KiB and keeps the rest in a file.
- **Pi.** `packages/agent/src/agent-loop.ts` is one loop of about 950 lines: `getSteeringMessages` after a step,
  `getFollowUpMessages` before stopping. Proof that a complete loop can be small.
- **Goose.** `agents/state_machine/mod.rs` runs the loop as an ordered list of small operations. `ops_stop_hook.rs` limits
  how often a stop hook may continue (8).
- **Hermes.** `agent/verification_stop.py build_verify_on_stop_nudge` decides from a record of actions, not from words, and is off by
  default. `agent/tool_guardrails.py` adds "change course" notes to results. `subagents/effect_fence.py` does not repeat calls
  after a restart. `agent/tool_executor.py` adds waiting user input to the tool results (`_apply_pending_steer_to_tool_results`). `agent/background_review.py` writes skills after a turn without measuring whether they help.
- **DeepSeek Harness.** `docs/agent-lifecycle.md`: input at the next step, one checkpoint before stopping, compaction and repeat of the
  step when the provider reports a full context. `docs/subsystems/subagent.md`: result goes to the parent or the caller.
- **Claude Code** (code.claude.com/docs, sub-agents page): own context window, narrowed tools, permission questions appear in the main
  conversation, background by default, result arrives as a notification in a later turn.

## 4. Topology

| | Single agent | **Soul with short-lived workers** | Permanent coordinator and workers |
|---|---|---|---|
| Simple chat | best | equally good: one more tool description | slower: routing or a second call |
| Long research, big code search | fills the conversation | separate context, report returns | separate context |
| Consistency when writing files | best | good: writes to one resource are serial | weak: several authors |
| State to keep and repair | least | little: a worker is a turn in the log | most: memory and identity per worker |
| Fits the present code | – | turn, join, receipt, `TaskReport`, background state exist | new scheduler and roles |

**Chosen: the middle one.** All compared products with subagents (Codex, OpenCode, Goose, Hermes, DeepSeek Harness, Claude Code) use this form. It keeps one speaker towards
the user, and a greeting pays about 100 tokens. The earlier note in this folder came to the same result.
Against it: workers cost extra tokens, and the model can use them when it should not. The limits (depth 1, three active,
shared budget, narrower rights) keep that small, and usage should be watched after release.

| Situation | Form |
|---|---|
| Answer, or a few tool calls | the turn itself |
| Read much to return little; independent questions | worker |
| One long command | background job of that tool |
| Depends on time or another person | commitment, then a new turn in the same place |

**Self-improvement: what is proven.** Improving prompts, playbooks or harness code works when a fixed test decides. DGM went from 20% to 50% on
SWE-bench (arXiv 2505.22954), SICA from 17% to 53% on a subset (2504.15228), GEPA beats a reinforcement method by 6% on average with fewer trials
(2507.19457), ACE reports +10.6% on agent tasks (2510.04618), Meta-Harness beats hand-written harnesses on TerminalBench-2 (2603.28052). These are the
authors' own benchmark results, made offline; one DGM run cost about USD 22,000. **Hype, or at least unproven:** an agent that
improves in daily use by editing its own skills without measuring. **Known risk:** DGM describes agents that satisfied the check instead of the
task, more often when the check was visible. Hence a small version: skills and hints only, a fixed check that is partly hidden, automatic rollback,
off by default at first.

## 5. Changes, in order of value

| # | Change | Result | Needs |
|---|---|---|---|
| 1 | `guardrail-wires` | Security and privacy rules take effect | – |
| 2 | `resume-turns-after-restart` | No silent end of a turn | – |
| 3 | `prompt-cost` | About one third of the tokens; stable cache prefix | – |
| 4 | `loop-hot-path` | Same speed at any history size | – |
| 5 | `loop-behaviour` | Listens during work, changes approach, finishes; parallel reads | 4 helps |
| 6 | `conversation-transcript` | Append-only conversation, compaction near the window | 4 |
| 7 | `ephemeral-workers` | Side tasks in their own context | 5 |
| 8 | `proactive-delivery` | Quiet hours, cap and digests work | – |
| 9 | `runtime-simplification` | One path for all souls, small files, about −440 lines | 4, 5, 10 |
| 10 | `remove-unused-code` | −1,344 lines plus tests; for another worker, in parallel | before 9 |
| 11 | `skill-self-improvement` | Measured learning; part A alone is already useful | 5 |

Differences from the expected list: the security, restart, prompt and proactive items were added because the evidence is stronger there than for new
features. Compaction is its own change because it alters every prompt.

Production lines: about −2,150 from 4, 5, 9 and 10 together; roughly +500 for workers. Estimates for the other additions are not
reliable enough to state. The verdict for each of the 171 functions without a production caller is in `remove-unused-code`.

## 6. For the owner to decide

1. **"The core changes only with evidence from the Lab."** Changes 2, 4, 5, 6, 7, 8 and 11 touch the core. They come with tests that fail today and the fixed
   evaluation gates, but no live Lab runs. The invariant stays; the question is whether this evidence is enough, or a Lab run is wanted first
   for 5, 6 and 11.
2. **Default of the proactive cap.** It is on in the configuration but had no effect. After change 8 it has. Quiet hours stay off until switched on.

3. **The 2.5 s wait on messaging channels.** Once `loop-behaviour` lets later messages join a running turn, this wait may no longer be needed.
   Not proposed yet; measure after that change.

No invariant blocks the design. "The gateway never learns" places the learning decisions in the core.

## 7. Limits of this research

- One machine, one live model, few calls. Latency numbers are single samples.
- The Palepale preset allows only one tool call per step, so parallel tools were not tested with a live model.
- Prompt variants were tested only with a greeting. `prompt-cost` includes a check with administration requests.
- No repository test suite was run, because no production code changed.
