# Waist-2 Protocol (`monoharness.body.v1`)

> Normative contract: the `monoharness.body.v1` OpenRPC document and the Draft 2020-12 JSON Schemas generated from it, both shipped with `monoharness-protocol`. Byte-identical regeneration and schema validity are checked by the `schema_validation` tests of `monoharness-protocol`.

Waist-2 (`monoharness.body.v1`) is the sole RPC boundary between **Gateway** (the `monoharness-gateway` crate) and external **Bodies** (standalone `AMQStudio/mono-*` adapters and the `cleanroom-body` example). All protocol structs and error codes live in `waist2` in `monoharness-protocol` and `facts` in `monoharness-protocol`. Every cross-body invariant follows `ARCHITECTURE.md` and `RESEARCH.md` (`R-36`, `R-37`, `R-38`, `R-42`, `R-43`, `R-44`, `R-49`).

---

## 1. Transport, Framing, and Version Negotiation

- **JSON-RPC 2.0 NDJSON**: One JSON object per newline (`\n`) over `stdio` or a local Unix domain socket (no shared-memory shortcuts). Verified in the Rust, TypeScript, and Python SDKs ([`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk)) and Gateway transport handlers in `waist2` in `monoharness-gateway`.
- **Headers**: Every request parameter object carries `headers: Waist2Headers`:
  - `idempotency_key: string` — dedup key across retries and crash restarts.
  - `protocol_version: { major: u16, minor: u16 }` — currently `{ major: 1, minor: 0 }` (`CURRENT_PROTOCOL_VERSION`).
  - `traceparent?: string` and `_meta?: Record<string, MetaValue>` — unknown `_meta` keys are ignored (`protocol_tests::unknown_fields_are_ignored`).
- **SemVer Negotiation (`M_msg == M_gw && m_msg <= m_gw`)**:
  Implemented in `version` in `monoharness-protocol` and enforced via `Waist2Headers::validate_version`. Any major mismatch or newer minor version (`m_msg > m_gw`) fails loudly with `-32004 ERR_UNSUPPORTED_VERSION` naming both received and supported versions (`Waist2Error::unsupported_version`).

---

## 2. Waist-2 Methods

Schema definitions: `Waist2Call` and `Waist2Method`.

| Method | Direction | Purpose | Schema |
|---|---|---|---|
| `body/discover` | Gateway -> Body | Handshake returning `body_id`, `protocol_version`, declared `places`, and deterministically sorted `capabilities` (`sort_capabilities`) with `capability_schema_hash`. | `BodyDiscoverParams` / `BodyDiscoverResult` |
| `body/heartbeat` | Gateway -> Body | Liveness ping carrying `body_id`, `BodyStatus` (`ready`, `busy`, `degraded`, `stopped`), and monotonic `timestamp_ms`. | `BodyHeartbeatParams` / `BodyHeartbeatResult` |
| `body/shutdown` | Gateway -> Body | Graceful shutdown request before stdio close. | `BodyShutdownParams` / `BodyShutdownResult` |
| `percept/emit` | Body -> Gateway | Emits an inbound sensation for a declared `place` and non-empty `audience` (`-32006` if absent/empty), with actor, payload, and optional `FModal` / `AttachmentHandle`s. | `PerceptEmitParams` / `PerceptEmitResult` |
| `action/execute` | Gateway -> Body | Dispatches an authorized action (`action_id`, `capability_id`, `places`, non-empty `audience`, `payload`, optional `timeout_ms`, `h_act`). `action_id` is an opaque string, unique across all souls of the process, so a body shared by several souls can deduplicate on it alone. | `ActionExecuteParams` / `ActionExecuteResult` |
| `action/cancel` | Gateway -> Body | Stops an action of a turn that was stopped (see *Stopping a turn*); returns `{ cancelled, receipt }` (`TerminationReason::CanceledByCore` / `PreemptedExternal`). | `ActionCancelParams` / `ActionCancelResult` |
| `action/receipt` | Body -> Gateway | Delivers asynchronous terminal/held `Receipt` for an accepted action; recorded once. | `ActionReceiptParams` / `ActionReceiptResult` |
| `approval/resolve` | Gateway -> Body / OOB Control -> Gateway | Settles a `Held` action once (`{ action_id, h_act, state_epoch, approved, resolver, resolved_at_ms, reason? }`; `reason` is what the owner wrote when denying); returns `{ applied }`. Inbound calls to Gateway (`handle_approval_resolve` in `waist2` in `monoharness-gateway`) reject in-band chat bodies (`from_in_band_body`) and accept only attested out-of-band control bodies registered via `register_out_of_band_control_body`. | `ApprovalResolveParams` / `ApprovalResolveResult` |
| `question/answer` | Bidirectional | Exchanges clarifying question answers. | `QuestionAnswerParams` / `QuestionAnswerResult` |
| `state/query` | Gateway -> Body | Crash-recovery state probe returning `{ action_id, status }` where `status` is `in_flight`, `terminal { receipt }`, or `unknown`. | `StateQueryParams` / `StateQueryResult` |
| `blob/put` | Bidirectional | Stages out-of-band attachment bytes (`<= 256 KiB` inline limit for messages) verified by SHA-256; returns `{ blob_ref, sha256, expires_at_ms }`. | `BlobPutParams` / `BlobPutResult` |
| `blob/get` | Bidirectional | Fetches staged blob bytes with optional `expected_sha256` verification (`-32005` on mismatch). | `BlobGetParams` / `BlobGetResult` |
| `hook/decide` | Gateway -> Body | Asks a plugin that declared a `guardrails.before_action` hook whether an action Guardrails allowed may be sent (`event`, `capability_id`, `action_id`, `payload`); returns `{ decision: "allow" \| "deny", reason? }`. | `HookDecideParams` / `HookDecideResult` |

---

## 3. Idempotency, Crash Recovery, Blobs, and Error Codes

### Dynamic Place Ownership (`percept/emit`)
- Bodies may declare static rooms in `body/discover.places` or return `places: []` for dynamic chat platforms (such as WhatsApp or Telegram).
- When an authenticated connected body sends `percept/emit` for a `place` not already present in `place_to_body`, Gateway dynamically binds `place -> body_id` on the first percept so subsequent `action/execute` and `action/cancel` requests route back to that body.
- Cross-body hijacking is rejected: if a `place` is already bound to a different active `body_id`, another body cannot take over its ownership.
- On disconnect or crash (`handle_body_disconnect` in `waist2` in `monoharness-gateway`), Gateway removes all static and dynamic place bindings belonging to that `body_id` (`st.place_to_body.retain(|_, owner| owner != body_id)`).

### Idempotency & `SIGKILL` Crash Recovery
- Bodies cache `(method, headers.idempotency_key)` responses on disk (`MONOHARNESS_BODY_STATE_DIR`, demonstrated in the `cleanroom-body` example) so replaying `action/execute` returns the identical result and receipt without re-executing side effects.
- After an abrupt crash (`SIGKILL`), Gateway restarts the body (`body/discover`) and issues `state/query` within the `5000 ms` TCK recovery bound (`B-MUST-03`), receiving `InFlight`, `Terminal { receipt }`, or `Unknown`. Gateway also records `Unknown` once on timeout/crash and rejects late conflicting receipts (`gateway_tests::crash_and_timeout_settle_once_as_unknown_while_sibling_runs_and_late_receipt_rejected`).

### Restarting in the middle of a turn
- When the whole process stopped (crash, kill, update) while actions were running, Gateway asks about each of them at the next start: one `state/query` per action to the connected bodies that offer its capability, with 5 seconds for a result. `terminal` settles the action with that receipt. After `in_flight` the body may still send its own `action/receipt` within the 5 seconds.
- For words to a chat of a connected app, only that app is asked. It keeps what it began (`MONOHARNESS_PLUGIN_STATE_DIR`), so `unknown` from it means that nothing was sent: the receipt is `failed`, and an answer that somebody waits for is given again.
- If no body can tell in time, the receipt is `unknown` with reason `interrupted_by_restart`. Gateway never sends the action again. The model is told that the action may or may not have happened and decides what to do, for example check with a read.
- The interrupted turn then goes on by itself, in the same conversation. A turn that waits for an approval or for the user's answer keeps waiting. A message that was recorded but not handled yet is handled now.
- A turn that is interrupted a second time without a successful action, an answer or a finished background job in between ends as failed with reason `restart_loop`.
- To give exact answers, a body has to keep its receipts on disk. A body that runs long work outside its own process should answer `in_flight` only while that work is still running.
- Limits: background jobs that a body runs itself stop with it, and the turn goes on without their result.

### Stopping a turn (`action/cancel`)
- When the user stops a turn, Core settles each unfinished action of that turn once, as `failed` with `canceled_by_core`, and Gateway sends `action/cancel` to the body that runs it. Actions of other turns and other souls are not touched. A request that still waits for approval is withdrawn.
- Gateway does not wait for the body. A receipt that arrives after the stop is ignored, and a body that never answers only leaves a warning in the log.
- A body has to read `action/cancel` while the action runs. Gateway sends it at once, also to a body that gets one action at a time, but a body that works on the thread that reads stdin sees it only when the action is over. The SDK reads on while actions run for bodies that declare `concurrent`. End child processes too.
- `action/cancel` can also name an action that has already returned but left a background job the turn was waiting for. The body decides: end work that only moved to the background because it was slow, keep a job that was started in the background on purpose, and answer `cancelled: false` without a receipt for a job it keeps.

### Several actions at once (`_meta.concurrent`)
- A body that answers `body/discover` with `_meta: { "concurrent": true }` gets the next `action/execute` while earlier ones still run, and may answer them in any order (`B-MAY-03`). Without it, Gateway sends one action at a time and waits for the answer.
- Which actions may overlap follows from the manifest. `read` and `network` capabilities run together. `write`, `exec` and capabilities without a `kind` run alone on their `resource`, and a read of that resource waits for them: the value that the JSON pointer finds in the payload, compared as written, or the whole body when none is declared. A messaging capability works on its conversation, so messages keep their order.
- Actions start in the order in which the assistant called them, and the assistant sees each result as it arrives, with a reference to its call.
- SDK: implement `ConcurrentBodyHandler` and call `run_stdio_concurrent` (Rust), or set `concurrent` on the handler (Python, TypeScript).

### Inline Media Strip (`<= 256 KiB`) & `blob/put` / `blob/get`
- `MAX_INLINE_ATTACHMENT_BYTES` in `facts` in `monoharness-protocol` bounds inline payloads at `256 KiB` (`262_144` bytes).
- Larger payloads are stripped before entering `Core` and transferred via `blob/put` / `blob/get` with `10 min` staging TTL (`STAGING_TTL_MS = 600_000` in `attachments` in `monoharness-gateway`).
- Both ends verify `byte_len` and SHA-256 hex digest before storing or referencing a blob in a `percept/emit`. Any mismatch fails immediately with `-32005 ERR_HASH_MISMATCH` (`attachment_tests::out_of_band_blob_put_get_hash_mismatch_and_60s_staging_ttl`, `B-MUST-06`).

### Typed Error Codes (`-32001 .. -32006`)

Defined in `waist2` in `monoharness-protocol` (`Waist2ErrorCode`):

| Code | Symbol | Meaning |
|---|---|---|
| `-32001` | `ERR_UNKNOWN_CAPABILITY` | Action names a capability not declared by the target body (`B-MUST-07`). |
| `-32002` | `ERR_DUPLICATE_IDEMPOTENCY` | Conflicting duplicate `idempotency_key`. |
| `-32003` | `ERR_INVALID_RECEIPT_TRANSITION` | Malformed parameters or invalid receipt state transition. |
| `-32004` | `ERR_UNSUPPORTED_VERSION` | Protocol version outside `(M_msg == M_gw && m_msg <= m_gw)`. |
| `-32005` | `ERR_HASH_MISMATCH` | SHA-256 or `byte_len` check failure on `blob/put` or `blob/get` (`B-MUST-06`). |
| `-32006` | `ERR_UNDECLARED_AUDIENCE` | `percept/emit` or `action/execute` omits audience or supplies `[]` (`B-SHOULD-03`). |

---

## 4. Option A Receipts & Delivery Timing

Every `facts` in `monoharness-protocol` carries one of the five canonical outcomes (`done`, `refused`, `held`, `failed`, `unknown`) plus Option A additive metadata (`R-36`, `R-37`):
- `termination_reason?: "normal" | "canceled_by_core" | "preempted_external" | "timed_out"`
- `progress?: f32` validated within finite `[0.0, 1.0]` (`Receipt::validate`)
- `delivered_units?: u64`
- `h_act?: HAct`, `reason_code?: string`, `detail?: string`, `timestamp_ms: Time`

Honest delivery timing (`cues` in `monoharness-gateway`): Gateway/body cue trackers enforce `d_art_ms = 0` (zero artificial typing delay), emit a non-verbal `working_cue` after `1000 ms`, and a `progress_note` at `10_000 ms` (`gateway_tests::lifecycle_cues_respect_1s_and_10s_boundaries_with_virtual_clock`, `B-SHOULD-02`).

---

## 5. Gateway Pre-Queue Subsystems (`crates/gateway/`)

Gateway is organized around a single `Core`-owner loop (`runtime` in `monoharness-gateway`) backed by three G2 subsystems:

1. **Cross-Body Identity & Bilateral Linking (`4.3`, `R-44`)** — `identity` in `monoharness-gateway`:
   - Precedence: configured `[[person]]` (`C_person`) -> active append-only link (`E_link`) -> length-prefixed `per_<hex32(BLAKE3("monoharness.actor.v1" || kappa(b, a)))>` where `kappa(b, a) = u32_le(|b|) || b || u32_le(|a|) || a`.
   - `HEURISTIC_MERGE_ENABLED = false` (`T_mu = +inf`): heuristic cross-body merging is disabled permanently. Verified by 6 tests in the `identity_tests` tests of `monoharness-gateway`.
2. **Attachment Custody (`4.4`, `R-37`)** — `attachments` in `monoharness-gateway`:
   - Strips `> 256 KiB` inline media, stages `blob/put`/`blob/get` with a `10 min` TTL, stores encrypted blobs at rest (`XChaCha20Poly1305`, scope-bound keys in `secrets` in `monoharness-gateway`), indexes SQLite `attachment_refs`, and performs synchronous `hard_forget` zero-residue scrub (`5` tests in the `attachment_tests` tests of `monoharness-gateway`).
3. **Pre-Queue Enrichment & Tool RAG (`4.5`, `R-38`)** — `prequeue` in `monoharness-gateway`:
   - Tags percept vectors with `embed_model_ver` (`EmbeddingGemma 2` in the process by default, or as HTTP/stdio/remote sidecar, `openai_compatible`, or `hash`), computes bounded `dialogue_act_gap` before queue insertion, and indexes discovered tools into hybrid BM25 + `256d` vector Tool RAG with deterministic BM25 fallback. The index does not change which tools a message is offered (see Capability Listing in the extension API page) (`4` tests in the `prequeue_tool_rag_tests` tests of `monoharness-gateway`).

---

## 6. Minimal Adapter Examples ([`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk))

All three SDK shims implement NDJSON framing, version checks, `idempotency_key` deduplication, `state/query`, `-32006` audience guards, and `blob/put`/`blob/get` SHA-256 verification. External bodies adding `SIGKILL` persistence read `MONOHARNESS_BODY_STATE_DIR` (see the `cleanroom-body` example, `331` lines, passing `B-MUST-01..07`).

### Rust (`monoharness_body_sdk` in `AMQStudio/mono-sdk`)

```rust
use monoharness_body_sdk::*;

struct EchoBody;
impl BodyHandler for EchoBody {
    fn discover(&mut self, _: BodyDiscoverParams) -> Result<BodyDiscoverResult, Waist2Error> { /* sorted caps */ todo!() }
    fn execute(&mut self, p: ActionExecuteParams) -> Result<ActionExecuteResult, Waist2Error> { /* check cap/place/aud */ todo!() }
    fn cancel(&mut self, p: ActionCancelParams) -> Result<ActionCancelResult, Waist2Error> { todo!() }
    fn resolve_approval(&mut self, p: ApprovalResolveParams) -> Result<ApprovalResolveResult, Waist2Error> { todo!() }
}
// Use BodyRuntime::run_stdio for in-memory NDJSON or add MONOHARNESS_BODY_STATE_DIR persistence for SIGKILL durability.
```

### TypeScript (`BodyAdapter` in `AMQStudio/mono-sdk`)

```ts
import { BodyAdapter, PROTOCOL_VERSION } from "../sdk/typescript/src/index.js";

const adapter = new BodyAdapter({
  discover: () => ({ body_id: "body:ts-demo", protocol_version: PROTOCOL_VERSION, places: ["demo:0"], capabilities: [] }),
  execute: async (p) => ({ accepted: true }),
  cancel: async () => ({ cancelled: true }),
  resolveApproval: async () => ({ applied: false }),
});
void adapter.runStdio();
```

### Python (`monoharness_sdk.py` in `AMQStudio/mono-sdk`)

```python
from monoharness_sdk import BodyAdapter, PROTOCOL_VERSION

class DemoBody:
    def discover(self, params):
        return {"body_id": "body:py-demo", "protocol_version": PROTOCOL_VERSION, "places": ["demo:0"], "capabilities": []}
    def execute(self, params):
        return {"accepted": True}
    def cancel(self, params):
        return {"cancelled": True}
    def resolve_approval(self, params):
        return {"applied": False}

BodyAdapter(DemoBody()).run_stdio()
```
