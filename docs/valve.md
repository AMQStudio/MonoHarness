# Policy Valve (`monoharness-valve`)

> Normative architecture: `ARCHITECTURE.md` (Absolute Lines 1 & 2, Four Doors). Implementation: the `monoharness-valve` crate (`policy`, `valve`, `approvals`, `rbac`, `taint`, `quiet_hours`, `reason_tags`, `config`).

`Valve` wraps `Core`'s decision loop deterministically over a single `ValveSnapshot` `(log_seq, t_now)` so that no external body, plugin, or untrusted prompt can bypass security boundaries.

---

## 1. Absolute Lines & Doors

### Absolute Lines
- **Absolute Line 1 (`SelfModify` / `identity_changing` owner-only)**: Only `Actor::"owner"` may trigger `Action::"SelfModify"` or capabilities with `identity_changing: true` (enforced directly in Rust before any policy-table lookup; classified `RiskTier::R3` with tag `ValveReasonTag::NonOwnerIdentityChange` for non-owners). Verified in `policy::tests::absolute_line_1_cannot_be_widened_by_table_override` and `valve_v2::proptest_h_act_place_order_invariant_and_r3_non_owner_identity`.
- **Absolute Line 2 (`VisibleScope` Isolation, `R-33`)**: No event outside the current `ContextPlan` `VisibleScope` reaches the prompt or cross-audience action without a valid logged `DeclassToken` matching `(event_id, context_audience, target_place, now <= expiry)`. Items outside scope are stripped (`DoorDecision::Strip`, `ValveReasonTag::Line2ScopeStripped`). Verified in `valve_v1::line2_enforces_visible_scope_and_validates_logged_owner_declass_token`.

### Four Doors
Implemented in `valve` in `monoharness-valve`:
1. `inbound` (`InboundPercept`): checks declared audience (`UnknownAudience`) and attested/known actor presence.
2. `context` (`ContextAssemble`): enforces `VisibleScope` and evaluates minimum turn taint `tau_turn`.
3. `action` (`InvokeCapability` / `SelfModify`): evaluates `PolicyBundle` allow/ask/deny rules, Line 1/Line 2, budgets/chain brake, quiet hours/proactive caps, taint quarantine, and `R_0..R_3` `PendingApproval`.
4. `memory_write` (`WriteMemory`): blocks tainted or unsigned-procedure writes (`TaintedProcedureWrite`), allowing owner-signed procedures and trusted non-procedure writes.

**Plugins come after the doors**: a plugin can ask to be consulted before an action is sent (`guardrails.before_action`, see [`extension-api.md`](extension-api.md)). The gateway asks it only after the action door allowed the action, and the plugin can only stop it.

### Messages to another conversation
A reply goes back to the conversation it came from. When a message would go to another place, the core tells the action door who is known to read that place:

- **Everyone there may already know what this conversation knows** (the readers are part of the action's audience): the normal rules apply.
- **Someone else reads it, or nobody knows who reads it**: if the owner asked, the action becomes one approval card that names the place and shows the text ("Send to room:family: dinner is at 7"), and it is sent after the owner approves. The same card appears when another assistant passed on what the owner said. For anyone else it is refused.
- A logged `DeclassToken` that covers all readers of the destination allows it without a card. Unknown readers cannot be covered.

### Linked accounts and earlier history
An account linked to a person without `retroactive_merge` does not see what that person said or was told elsewhere before the link: those items are left out of its prompt, recall, files and shared user facts. What was said in its own chat stays visible, and so does everything from the link on. Accounts listed in `[[person]]` are the person from the start and see everything. A summary written after the link counts as new, even when it is made from older items.

---

## 2. Deterministic Policy Table (`PolicyBundle`)

- **No external SMT solver**: `policy` in `monoharness-valve` evaluates rules using a plain deterministic `allow` / `ask` / `deny` table (`PolicyBundle`, `PolicyEffect`, `Decision`).
- **Nine built-in rules (`DEFAULT_POLICY_RULES`)**: `rule_01_permit_inbound`, `rule_02_permit_context`, `rule_03_permit_owner_self_modify`, `rule_04_permit_owner_invoke`, `rule_05_permit_non_owner_invoke`, `rule_06_permit_owner_write_memory`, `rule_07_permit_non_owner_write_memory`, `rule_08_forbid_non_owner_self_modify`, and `rule_09_forbid_non_owner_identity_changing`. Absolute Line 1 (Rules #8 and #9) is checked directly in Rust before any per-tool override lookup so no table override can widen it (`policy::tests::table_matches_all_nine_legacy_cedar_rules_exhaustively` and `policy::tests::absolute_line_1_cannot_be_widened_by_table_override`).
- **Presence & Role Attestation**: `room_present` and `physically_present` roles are derived exclusively from attested hardware/place records with TTL expiry (`room_presence_ttl_s`, `physical_presence_ttl_s`, `physical_room_radius_m` in `config` in `monoharness-valve`), never from message text (`valve_v1::admin_text_spoof_denied_and_presence_ttl_enforced`).
- **Three approval modes (`ApprovalMode` in `rbac` in `monoharness-valve`)**: `strict` (ask always; alias `request`), `default` (approve for me; alias `auto`, default for new installs), and `yolo` (never ask). Absolute Lines 1 and 2 and explicit deny overrides still hold in every mode.

---

## 3. Risk Tiers (`R_0..R_3`), `PendingApproval`, & `H_act` Binding

Defined in `approvals` in `monoharness-valve` (`R-42`):

| Tier | Trigger Conditions (from flags/snapshot, never model text) | Valve Disposition |
|---|---|---|
| `R0` | `kind = "read"` or `communicative`, with none of the flags below | Permitted (subject to budgets/quiet hours) |
| `R1` | Any other capability: `kind` is `write`, `exec`, `network` or not declared | Permitted |
| `R2` | `identity_changing` (owner), `irreversible`, `handles_credentials_or_money`, or an `R1` capability called in a non-`Trusted` turn | Held as `PendingApproval` (`MAX_RETRY_ON_HELD = 0`) |
| `R3` | Non-owner `identity_changing`, unauthorized cross-audience act, or bad/stale `H_act` | Hard `Refuse` |

The tier comes only from the flags a capability declares, never from its name. A capability that declares no `kind` counts as changing state, so a plugin that only reads should say so.

### `H_act` & TOCTOU / Loopjacking Defense
- **Canonical Action Hash `H_act`**: Built over canonicalized JSON payload (`canonical_json_bytes` sorts map keys recursively) plus `(capability_id, sorted_dedup_places, audience, body_id)` — independent of `places` ordering (`valve_v2::proptest_h_act_place_order_invariant_and_r3_non_owner_identity`).
- **TTL, `state_epoch`, & Sliding Caps**:
  - `APPROVAL_TTL_CHAT_S = 86400` (a day) for chat/standard places. When a request runs out, the turn gets the refusal `approval_expired` and goes on.
  - A step that was chosen before the last words in its turn were read is not asked about: it gets the refusal `valve.approval.unread_message`, and the model reads these words first. "Stop, do not send it" is thus heard although the step was already on its way.
  - `APPROVAL_TTL_EMBODIED_S = 30` (`30 s`) for physical actions: the capability declares a `sensed_effect`, or its place is an embodied one.
  - Approval consumption requires matching `action_id`, matching `h_act`, matching `state_epoch`, and `now <= expires_at_ms`; any mutation, epoch drift, replay, or expiry returns `ValveReasonTag::StaleOrMismatchedApproval` (`valve_v2::loopjacking_and_toctou_mutations_epoch_drift_and_ttl_expiry_refused`).
  - Oversight caps: at most `MAX_PENDING_QUEUE = 10` requests wait at once, and at most `MAX_PROMPTS_PER_HOUR = 6` that nobody answered are shown in an hour. Of these, turns that somebody else began, such as a customer who writes, get `MAX_UNTRUSTED_PROMPTS_PER_HOUR = 2`, so nobody can flood the owner with cards. A request that was answered does not count, and the counts start anew when the owner writes. The same request (`H_act`) is shown again only after `DEDUP_COOLDOWN_S = 600`, or once the owner has written again.

### Refused before anybody is asked
Some calls cannot work or are plainly wrong. The gateway refuses them before a card appears, and the assistant reads why:
- a setting that does not exist;
- words for a chat whose app is not connected, since nothing would be sent;
- a phone number that is one digit off a number somebody wrote. Models lose repeated digits when they copy.

---

## 4. Who Is Answered

By default an assistant answers the owner and the people the owner added; messages of others are kept and get no answer. Three settings in `[valve]` change that:

| Setting | Meaning |
|---|---|
| `answer_everyone` | Everybody who writes is answered, for a shop or an organisation. |
| `never_answer` | People and groups that are never answered, whatever else is set. |
| `always_answer` | People and groups that are answered although `answer_everyone` is off. The assistant serves a group named here: a question on what its instructions are about is its own, and nobody has to call it. |
| `guest_in` | Groups of other people where the assistant joins in without being called, such as a class. It answers only what it knows, after 30 seconds in which nobody else did. In doubt it is silent. A group in both lists counts as one of these. |

In the groups of the last two lists a small request to the model reads what nobody addressed to the assistant, less often the busier the group is. It answers one question: who is left waiting if the assistant stays silent, and for whom?

| What is open | What the assistant does |
|---|---|
| Nothing: news, thanks, jokes, small talk | It is silent. |
| Something for the assistant, by its name, by what it said before, or because it serves the group | It answers, also when it can only say that it does not know. |
| Something that anybody could answer, and it knows the answer | It waits 30 seconds, looks again and answers if nobody did. |
| Something for a certain person, or it does not know the answer | It is silent. |
| Somebody can be harmed within minutes, and it knows what to do | It answers at once. |

A quote of the assistant is read like this too, unless it answers a question of the assistant. While the model cannot say who is meant, the assistant stays silent there and asks again for ten minutes; after that it tells you once in your chat. What people there say it should leave alone is kept in `group_lessons.json` in the data folder; delete the file to forget it.

An entry is a phone number, the name somebody writes under, or the full name of a group. A number matches however it is written: `0812…`, `62812…` and `+62 812…` are the same one. A longer number with the same end is somebody else. A number is safer than a name, which anybody can take.

What somebody may ask, and which of your files the assistant opens for them, is set with `may` and `sees` on a `[[person]]`; the assistant does that when you tell it, on a card you confirm:

```toml
[[person]]
actor_id = "per_board"
name = "Board of the club"
may = "ask about the cash book"
sees = [{ tool = "workspace.read", with = { path = "cash.md" }, of = "soul" }]
accounts = [{ body_id = "group", account_id = "wa:group:1203…@g.us" }]
```

- `of` is the assistant that has the file, whichever assistant answers there. Without it, the one that answers looks in its own.
- `body_id = "*"` is a phone number in any app: one person.
- `body_id = "group"` is a group, by its id: everybody who writes there, and only there. A name is not enough, because anybody can give a group any name; the assistant looks up the id of the name you say.
- `actor_id = "everybody"` counts for all who write.
- What one person may see is shown to them in a private chat. In a group others read along, so there only what the group or everybody may see counts.

---

## 5. Three-Door Taint Quarantine (`R-43`), Budgets, & Quiet Hours (`R-46`)

- **3-Door Taint Quarantine (`taint` in `monoharness-valve`)**:
  - Turn taint `tau_turn = min(snapshot_taint, Segments in ContextPlan)` via `Taint::join_min`. There are strictly two trust levels: `Untrusted < Trusted` (no `Provisional` level).
  - Under `tau_turn < Trusted`: `R0` replies remain allowed; `>= R2` or owner `identity_changing` require explicit `ApprovalGrant(H_act)`; cross-audience acts without `DeclassToken` are refused (`valve_v2::three_door_taint_quarantine_prompt_injection_torture_suite`).
  - A tool that declares `undoable` stays at `R1` under outside text when the owner's turn uses it, or a turn that the owner's assistant gave to another one (`observe_trusted_start`; not when others wrote what it passes on): every change is kept with what stood there before, so the owner is not asked. `irreversible`, `identity_changing` and `handles_credentials_or_money` win over it.
  - Receipts of the gateway's own `system.*` state tools (config inspect, status, subscription, soul management) do not lower turn taint; schedules and other tools carrying outside content (web, files, plugins) still do.
  - A `network` tool stays allowed under outside text when every address in its arguments was named by a person or by the result of an earlier network tool in the conversation. An address the assistant wrote first could carry private data out, so it needs approval. A tool without an argument schema always needs approval.
  - A refused action returns a receipt with the rule, a plain-language reason and an instruction not to retry; a second identical refusal in one turn ends the turn with that explanation.
- **Token Budget & Chain Brake**:
  - Enforces optional `model.daily_token_budget` (`Option<u64>`, absent/`null` means unlimited) as one UTC-day cap across all assistants, seeded from all assistant logs at startup and updated live for every call (including restarts, creation, and deletion). Each assistant may also set `limits.daily_token_budget` as an extra cap on its own calls only; whichever limit is reached first stops calls, warns once at 80% and 100% per limit, and bounds a task's quarter share using the smaller remaining headroom.
  - Enforces `max_chain_wakes` (`8` default), blocking excess monitors/wakes (`BudgetExhausted`, `ChainBrake`) while exempting single-shot promises.
- **DST-Safe Quiet Hours & Proactive Digests (`quiet_hours` in `monoharness-valve`)**:
  - Uses `jiff::tz::TimeZone` (IANA timezones, no fixed offsets) for local wall-clock evaluation across the quiet window, to the minute (`22:00..07:00` default).
  - Non-urgent proactive notifications during quiet hours batch into `3x/day` digest hours `DIGEST_HOURS_LOCAL = [8, 13, 19]` (`ValveReasonTag::QuietHoursDigest`), capped at `PROACTIVE_DAILY_CAP = 8` a day for each person it goes to (`DailyCapReached`). A digest hour inside the quiet window is left out; when none remains, the digest comes when the window ends.
  - A watched chat, and a schedule that runs all the time (`*/15 * * * *`), do not start inside the quiet window. When it ends they start once and cover everything since. A schedule with an hour that somebody chose keeps its time.
  - Proactive classification derives strictly from `TurnCause` (`person`, `automated_peer`, `requested`, `proactive`, `digest`), never from urgency cutoffs or wordlists. Held items are persisted as `digest:` commitments in Core's commitment book and delivered once per `(place, audience)` group after the digest message obtains a receipt.

---

## 6. Canonical Reason Tags, `[SELF_GUIDE]`, and Configuration Toggles

### Exhaustive `ValveReasonTag` Table (`reason_tags` in `monoharness-valve`)
All 14 canonical `ValveReasonTag` variants map compile-time exhaustively to non-leaky `ValveGuideEntry` cues (no internal policy rules or numeric thresholds exposed in prompts) and feed `build_valve_self_snapshot -> ValveSelfSnapshot` (`valve_v1::valve_self_snapshot_zero_drift_parity_and_exhaustive_reason_guide`):
`PendingApproval`, `quiet_hours_digest`, `stale_or_mismatched_approval`, `oversight_budget_exhausted`, `taint_blocked`, `non_owner_identity_change`, `line2_scope_stripped`, `unknown_audience`, `budget_exhausted`, `chain_brake`, `cedar_denied`, `tainted_procedure_write`, `daily_cap_reached`, `peer_loop_brake`.

### Configuration Toggles (`config` in `monoharness-valve`)
Setting `ValveConfig::mode` (`Enforcing`, `Partial`, `Off`) or individual `ValveRuleToggle` booleans toggles only that rule (`valve_v1::toggleability_disables_only_target_rule_and_logs_changes`):

| `ValveConfig` Field | `ValveRuleToggle` | Default | Rule Controlled |
|---|---|---|---|
| `cedar_enabled` | `cedar_abac` | `true` | `PolicyBundle` allow/ask/deny evaluation |
| `attested_roles_enabled` | `attested_roles` | `true` | Place/physical presence role derivation |
| `line2_enabled` | `line2_scope` | `true` | Absolute Line 2 `VisibleScope` enforcement |
| `budget_guard_enabled` | `budget_guard` | `true` | `daily_token_budget` enforcement |
| `chain_brake_enabled` | `chain_brake` | `false` | `max_chain_wakes` causal chain brake (opt-in) |
| `memory_write_guard_enabled` | `memory_write_guard` | `true` | Tainted/unsigned procedure memory-write block |
| `pending_approval_enabled` | `pending_approval` | `true` | `R_2` `PendingApproval`, TTL, and queue/hourly caps |
| `taint_blocking_enabled` | `taint_blocking` | `true` | 3-door provenance taint quarantine |
| `quiet_hours_enabled` | `quiet_hours` | `false` | Quiet hours `[quiet_start_hour, quiet_end_hour)` & digest batching |
| `proactive_cap_enabled` | `proactive_cap` | `true` | `proactive_daily_cap` (`8/day`) enforcement |
| `peer_loop_brake_enabled` | `peer_loop_brake` | `true` | Consecutive automated peer turn brake (`max_consecutive_automated_turns = 4`, `max_a2a_hops = 3`) |
| `rbac_enabled` | `rbac` | `true` | RBAC narrowing (`[roles]`, `[places]`, `[[person]].roles`) |

---

## 7. Verification

Run `cargo test -p monoharness-valve` to execute the policy table, `valve_v1`, `valve_v2`, and RBAC tests. The `door_verdict` Criterion benchmark lives in `monoharness-valve` (`cargo bench -p monoharness-valve --bench door_verdict`).
