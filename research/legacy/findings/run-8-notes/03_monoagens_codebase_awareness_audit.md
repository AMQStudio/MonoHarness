# Run 8 Supporting Note 03 — MonoAgens Codebase Awareness Audit & `ARCHITECTURE.md` Guardrails (`R-74`, `C-16`–`C-23`)

- **Date:** `2026-12-05`
- **Track:** `R-74` (Exact Codebase Audit of MonoAgens Situational/Runtime Awareness Signals & Architectural Invariants)
- **Verification Discipline:** Grounded directly in `/home/muqsith/Projects/MonoHarness` (commit `6c866ab`) with verbatim `file://` line references. Zero code or `ARCHITECTURE.md` modified.

---

## 1. Place & Channel Provenance (`C-16`)

### (A) Reaches Model Prompt Today
- Current wake `target_place` raw `PlaceId` inside `[SELF_GUIDE]`: `scope: audience=<N> place=<raw>` ([`context.rs:526-530`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L526-L530), [`render.rs:206-213`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L206-L213)).
- Raw `places=[...]` on disclosed capabilities ([`render.rs:693-713`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L693-L713)) and `[COMMITMENTS]` ([`render.rs:862-905`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L862-L905)).

### (B) Exists in Codebase, DROPPED Before Prompt
- **Every event's `place` is dropped from `ContextSegment`:** [`ContextSegment`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L134-L149) has **no `place` field**. [`segment_from_event`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L852-L882) discards `rec.place`. [`segment_from_recalled`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L886-L917) places `item.place` inside `recollection: Some(RecollectionConstraint { place, .. })` *only* when `item.recollected == true`, AND [`render_segment`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L1171-L1268) **never prints `seg.recollection.place`** (only checks `.is_some()` at [`render.rs:1212-1216`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L1212-L1216)). Result: `[RECALLED]`, `[WORKING_SET]`, `[PLACE_TAIL]`, and `[TRIGGER]` emit **zero `place=` provenance**.
- **Human-friendly plugin/body labels exist in Gateway/Router/Config but never reach `RenderExtras`:** `BodyRouter::body_display_names()` from `_meta.display_name` ([`waist2.rs:391, 694, 957-984`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/waist2.rs#L391)), `BodyRouter.place_to_body` ([`waist2.rs:390`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/waist2.rs#L390)), `PluginConfig.display_name` ([`config/mod.rs:124`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config/mod.rs#L124), [`config/plugins.rs:53`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config/plugins.rs#L53)), `friendly_plugin_label` ([`capabilities.rs:30`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/capabilities.rs#L30)), and `resolve_place_plugin` ([`governance/approvals.rs:114-136`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/governance/approvals.rs#L114-L136)) — currently TUI/admin-only ([`owner.rs:736-801`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/owner.rs#L736-L801)).
- **Connected body health & presence:** `CoreState.body_states: BTreeMap<BodyId, BodyStatus>` ([`state/mod.rs:130`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/state/mod.rs#L130)) and `CoreState.place_presence` ([`state/mod.rs:138`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/state/mod.rs#L138)) are omitted from `CoreSelfSnapshot` and `[SELF_GUIDE]`.

### (C) Completely Missing
- Place-level human labels / room titles / chat kinds (DM vs group title) in protocol/config (`[places."<id>"]` at [`config/valve.rs:119-132`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config/valve.rs#L119-L132) only stores `allow`/`deny`).

---

## 2. Actor / People Awareness (`C-17`)

### (A) Reaches Model Prompt Today
- Opaque `by=<origin_actor>` on each segment ([`render.rs:1208`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L1208): `per_owner`, `guest_<hex16>`, `per_<hex32>`, `soul`).
- `[SOURCE_CARDS]` ([`render.rs:824-844`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L824-L844)): `- actor=<id> alpha=.. beta=.. closeness=.. trusted_origin=..`.

### (B) Exists in Codebase, DROPPED Before Prompt
- `SourceLedgerCard` ([`context.rs:185-195`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L185-L195)) computes `witnessed_count`, `open_requests_count`, `ungrounded_told_count`, `false_belief_count` — all 4 ignored by `render_source_cards`.
- `PersonMappingConfig` ([`config/mod.rs:311-316`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config/mod.rs#L311-L316), [`config/people.rs:66-144`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config/people.rs#L66-L144)) stores `is_owner`, `roles`, and linked `(body_id, account_id)` accounts — none reach prompt.
- `RoleDefinition` ([`valve/src/rbac.rs:116`](file:///home/muqsith/Projects/MonoHarness/crates/valve/src/rbac.rs#L116), [`config/valve.rs:94-115`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config/valve.rs#L94-L115)) ALREADY carries `name`, `base: RoleTier`, `label: Option<String>`, AND `context: Option<String>` (e.g. `"verified friend"`) — completely dropped before prompt rendering!
- `IdentityResolver.guest_aliases` ([`identity.rs:91-95, 319`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/identity.rs#L91-L95)) and WhatsApp `contact.display_name` ([`plugins/whatsapp/src/inbound.rs:770`](file:///home/muqsith/Projects/MonoHarness/plugins/whatsapp/src/inbound.rs#L770)) never reach the prompt.

### (C) Completely Missing
- `[[person]]` in `monoagens.toml` ([`config/people.rs:73-143`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config/people.rs#L73-L143), [`config_keys.rs:82-89`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config_keys.rs#L82-L89)) has no `display_name` / `name` field; `RenderExtras` has no `VisibleScope`-filtered participant metadata map.

---

## 3. Temporal & Timezone Awareness (`C-18`)

### (A) Reaches Model Prompt Today
- `[TEMPORAL]` ([`render.rs:1131-1148`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L1131-L1148)): `<now>YYYY-MM-DDTHH:MM:SS.sssZ</now>` strictly in UTC via [`format_absolute_utc`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L40-L63), `knowledge_cutoff: none` (always `none` in prod), optional `anchor_check_due: true`.
- Every segment `time=` and commitment `due=`/`expiry=` formatted strictly in UTC ([`render.rs:883-884, 1186`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L883-L884)).

### (B) Exists in Codebase, DROPPED Before Prompt
- `ValveSnapshot.recipient_timezones: BTreeMap<ActorId, String>` ([`valve/src/snapshot.rs:90`](file:///home/muqsith/Projects/MonoHarness/crates/valve/src/snapshot.rs#L90)) and DST-safe `jiff` evaluator `evaluate_recipient_local_time` ([`valve/src/quiet_hours.rs:68-98`](file:///home/muqsith/Projects/MonoHarness/crates/valve/src/quiet_hours.rs#L68-L98)) ALREADY exist in `crates/valve`, AND `Core::set_knowledge_cutoff` ([`core/src/lib.rs:681`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/lib.rs#L681)) exists in Core.
- Yet neither `boot_gateway_runtime` ([`cli/src/common.rs:207-211`](file:///home/muqsith/Projects/MonoHarness/crates/cli/src/common.rs#L207-L211)) nor `ValveDoorController::sync_runtime_state` ([`gateway/src/seams.rs:405-420`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/seams.rs#L405-L420)) populates `recipient_timezones` or `active_recipient` (so `build_valve_self_snapshot` at [`valve/src/reason_tags.rs:243-256`](file:///home/muqsith/Projects/MonoHarness/crates/valve/src/reason_tags.rs#L243-L256) falls back to `"UTC"` / `None`), and `set_knowledge_cutoff` is never called outside tests.

### (C) Completely Missing
- No `timezone` / `quiet_hours_tz` key in `monoagens.toml` ([`config_keys.rs:11-101`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/config_keys.rs#L11-L101)).
- No local wall-clock time, UTC offset, or weekday in `[TEMPORAL]` or segment headers.

---

## 4. Context Window, Token Budget, Model, Config & Prompt Caching (`C-19`, `C-20`)

### (A) Reaches Model Prompt Today
- `[SELF_GUIDE]` ([`render.rs:181-266`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L181-L266)): protocol version, neural gate `mode=active|fallback`, neural safetensors `model=<blake3_12>` (NOT LLM model), `adapt=on`, scope summary, `[TRUSTED_VALVE_SNAPSHOT]`, 4 static lines.
- `[SELF_CARD]` ([`render.rs:797-822`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L797-L822)): reliability alpha/beta, mean delivery latency, calibration samples/brier, `budget_headroom_ratio` (ratio only), principle alpha/beta, contradiction flags.
- Working-set cues (`auto_recall active`, `recent_receipt_cues`).

### (B) Exists in Codebase, DROPPED Before Prompt
- **Context budget & evictions:** `ContextSections.budget_bytes` (`CoreConfig.max_context_bytes` = 32,768B, [`core/src/config.rs:126`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/config.rs#L126)), `total_estimated_bytes` ([`context.rs:706-707`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L706-L707)), and `ContextPlan.dropped_items: Vec<DroppedContextItem>` ([`ports.rs:83`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/ports.rs#L83), [`context.rs:924-1025`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L924-L1025)) are computed every wake and never rendered.
- **`CoreSelfCard` dropped fields** ([`context.rs:167-174`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L167-L174)): `degraded_capabilities`, `calibration_ece`, `calibration_auroc_2`, `calibration_meta_d_prime`, `calibration_bias`.
- **Model & runtime config:** Active LLM `provider` + `model` per purpose (`LiveModel`, [`provider.rs:503-540`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/provider.rs#L503-L540)), discovered `ModelInfo.context_length` ([`reason/src/model/discovery.rs:29`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/model/discovery.rs#L29)), `max_output_tokens`, `temperature`, per-turn `req.reasoning_effort` mapped from `plan.compute_tier` ([`runtime.rs:1546-1552, 2040-2042`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/runtime.rs#L1546-L1552)), `DailyBudgetTracker` exact `used_tokens`/`daily_limit`/`UsageRow` ([`provider.rs:94-218`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/provider.rs#L94-L218)), `soul.name` (TUI-only), `soul.language` (fallback notices only), `valve.guest_access`, `PluginStartupReport` ([`runtime.rs:390-394`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/runtime.rs#L390-L394)).
- **`RenderExtras` underutilized on live path:** `GatewayModelExecutor::prepare_request` ([`provider.rs:889-900`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/provider.rs#L889-L900)) constructs `RenderExtras::default()` and only calls `populate_payloads_from_store`, leaving `item_credences`, `receipts`, `known_capability_hashes`, `auto_recall_override`, and `attachments` empty.

### (C) Prompt Caching (`static_prefix`) Bug (`C-20`)
- `RenderedContext.static_prefix` -> `MessageRole::System`; `dynamic_context` -> `MessageRole::User` ([`render.rs:455-458, 483-570`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L455-L458)).
- **Active cache-busters in `static_prefix`:** `[SELF_GUIDE]` currently embeds volatile per-wake/per-place fields inside the System message: `audience_count`, `target_place`, `active_declass_tokens` ([`render.rs:206-221`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L206-L221)), and `ValveSelfSnapshot`'s `quiet_hours_active`, `pending_approval_count`, `daily_cap_remaining`, `opaque_tags` ([`render.rs:231-252`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L231-L252)). Furthermore, `compute_static_prefix_digest` ([`context.rs:822-833`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/context.rs#L822-L833)) hashes `auto_recall_state` (not rendered in `static_prefix`) while omitting `daily_cap_remaining`/`opaque_tags` (which ARE rendered in `static_prefix`).

---

## 5. Five-Part Root Cause of Anaphoric Cross-Channel Recall Failure (`C-21`, `C-22`, `C-23`)

Why `"oh yaaaa, dimana aku ngomong itu?"` on Telegram missed `cli:terminal` `id=6` (`"Halo! Nama saya Muqsith, saya tinggal di Bandung dan suka kopi tubruk"`) and misattributed WhatsApp `id=1769` (`"kopi tubruk ?"`) to Telegram:

1. **Trigger-only recall query (`C-21`, [`context_emit.rs:59-97`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/turn/context_emit.rs#L59-L97)):** `wake_reasoning_for_event_with_extra` sets `query.query_event_id = Some(trigger.id)` and `query.query_embeddings = trigger's embeddings` ONLY. Antecedent topic tokens/embeddings in recent `place_tail` turns (`"kopi tubruk"`, `"Muqsith"`) are never blended into recall.
2. **Raw JSON envelope pollution in FTS5 & Pre-Queue Embeddings (`C-22`, [`store/src/lib.rs:458-505`](file:///home/muqsith/Projects/MonoHarness/crates/store/src/lib.rs#L458-L505), [`store/src/text.rs:26-48`](file:///home/muqsith/Projects/MonoHarness/crates/store/src/text.rs#L26-L48), [`gateway/src/prequeue.rs:798-806`](file:///home/muqsith/Projects/MonoHarness/crates/gateway/src/prequeue.rs#L798-L806)):** `unwrap_chat_text_envelope` ([`render.rs:338-371`](file:///home/muqsith/Projects/MonoHarness/crates/reason/src/render.rs#L338-L371)) runs ONLY at prompt render time! Both FTS5 indexing/querying and EmbeddingGemma 2 consume raw JSON bytes (`{"type":"text","message_id":"...","text":"oh yaaaa, dimana aku ngomong itu?"}`). Consequently, FTS5 queries `"type" OR "text" OR "message_id" OR ...`, biasing retrieval toward recent JSON-envelope WA/TG messages while plain-text `cli:terminal` records share zero JSON boilerplate tokens.
3. **Recency (`B`) dominates weak-cosine queries ([`recall/engine.rs:391-396`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/recall/engine.rs#L391-L396)):** Score = `0.35 * B + 0.50 * cos + 0.15 * imp`. Short anaphoric queries have weak semantic cosine to `id=6`, so recent turns with high base-level activation `B` win top-k.
4. **Explicit `memory.recall` ignores `action.payload` & `seed_concepts` (`C-23`, [`context_emit.rs:501-580, 929-945`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/turn/context_emit.rs#L501-L580), [`recall/engine.rs:60`](file:///home/muqsith/Projects/MonoHarness/crates/core/src/recall/engine.rs#L60)):** Even if the model explicitly invokes `memory.recall` to look up `"kopi tubruk"`, `execute_memory_recall_act` **ignores `action.payload`**, falls back to `used_ids.first() || trigger.caused_by.first()`, and `RecallQuery.seed_concepts` is completely unused inside `run_recall_with_model`.
5. **Missing `place=` on rendered segments (`C-16`):** Even when WA `id=1769` enters `[RECALLED]`, `render_segment` prints no `place=`, leaving the model blind to its WhatsApp origin.

---

## 6. Non-Negotiable `ARCHITECTURE.md` Guardrails

1. **Small, generic, additive, owner-only Protocol** ([`ARCHITECTURE.md:56-58`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L56-L58)): Only facts meaningful across *all* bodies (chat, terminal, home, robot, game).
2. **Translation strictly at the edge** ([`ARCHITECTURE.md:60-62`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L60-L62)): Plugins translate platform formats into the 6 generic facts.
3. **Content-blind, platform/capability/provider-agnostic Core** ([`ARCHITECTURE.md:85-87`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L85-L87)): Core only sees opaque IDs, numbers, and descriptors; zero prose/templates in Core.
4. **No emotions/moods & ZERO hard-coded word lists** ([`ARCHITECTURE.md:96-97`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L96-L97)): Never add language/anaphora keyword lists or regex heuristics in Core; use structural signals (thread embeddings, explicit model-authored `memory.recall` queries) instead.
5. **Mandatory neutral neural fallback & Core complexity budget** ([`ARCHITECTURE.md:89-94, 267-271`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L89-L94)): Prefer Gateway `RenderExtras` + `reason/src/render.rs` + additive `ContextSegment.place` over new Core mechanisms.
6. **Platform-agnostic, non-learning Gateway** ([`ARCHITECTURE.md:111-115`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L111-L115)): Never hard-code `"wa:" -> "WhatsApp"` in `crates/gateway`; derive labels purely from plugin-declared `_meta.display_name` / `PluginConfig.display_name` + `BodyRouter.place_to_body`.
7. **Valve first-and-last, deterministic** ([`ARCHITECTURE.md:124-128`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L124-L128)): Secondary hooks only narrow.
8. **One-way crate DAG** ([`ARCHITECTURE.md:212-214`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L212-L214)): `Protocol <- Core <- Gateway <- Plugins`.
9. **Two Absolute Lines & `VisibleScope` `Δ_NI = 0`** ([`ARCHITECTURE.md:218-227`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L218-L227)): Private content AND metadata (display names, place names, recalled provenance, owner topology) must never leak across audiences or RBAC tiers.
10. **Record-first, deterministic replay & injected `Clock`** ([`ARCHITECTURE.md:178-182, 255-259`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L178-L182)): Never read ambient wall clock or OS timezone directly inside Core; pass explicit configured timezone via Gateway/RenderExtras so replay stays 100% deterministic. Never leak secrets/endpoints ([`ARCHITECTURE.md:242-247`](file:///home/muqsith/Projects/MonoHarness/ARCHITECTURE.md#L242-L247)).
