# Design: Unify Turn Event & Parts Model

## Context

Kondisi kode saat change ini ditulis (diverifikasi via CodeGraph/rg, 2026-12-18):

- `crates/web/src/turn_registry.rs`
  - `enum TurnEvent` (19 varian: `Started`, `Part{part: Value}`,
    `SessionTitle`, `Phase`, `Thinking`, `Delta`, `Media`,
    `ApprovalRequested`, `ToolCall`, `ToolResult`, `Bg{Started,Update,Exited}`,
    `TaskUpdate`, `QuestionAsked`, `QuestionAnswered`, `TurnExit`, `Error`, `Done`).
  - `struct TurnRecord { ordered, parts: Vec<Value>, thinking_chunks,
    thinking_marks, tool_calls, bg_tasks, tasks, draft_text, media, … ,
    tx: broadcast::Sender<TurnEvent> }`; kanal per turn
    `TURN_CHANNEL_CAPACITY = 1024`.
  - `TurnRecord::project` menerjemahkan sebagian event ke part (hanya bila
    `ordered`), `upsert_part`, `to_trace`, `parked_exit_reason`.
  - `TurnRegistry::reattach` membangun event **sintetis** dari state.
  - `struct TurnTrace` dipersist ke `web_turn_traces.json` dengan `parts`
    + field legacy (`assistant_text`, `reasoning`, `tool_calls`, `steps`,
    `bg_tasks`, `tasks`, `error*`). `TurnToolCall.status: Option<String>`.
- `crates/web/src/routes.rs`
  - `run_turn_driver`: `PreviewEvent::Phase{phase:"retry"}` mengosongkan
    `current_draft` lalu mem-publish `TurnEvent::Phase`.
  - `is_park_exit_reason` + `sse_event_closes_stream` menutup stream pada
    `awaiting_approval | waiting_for_question | waiting_background`.
  - `turn_event_sse_stream` dan forwarder antrean di `chat_sse_response`
    (kanal 128) sama-sama `Lagged(_) => continue`.
  - `turn_stream_handler` (`GET /api/turns/{turn_id}/stream`) →
    `reattach` → `turn_event_sse_stream`.
  - `merge_traces_into_messages` / `apply_trace_to_assistant_msg`
    menempelkan trace ke pesan riwayat; selama turn aktif, `GET
    /messages` belum punya `parts` (bukti T30).
- `crates/web/src/sse.rs::sse_event` tidak menyetel `id:`.
- `web/src/api/client.ts::readSseStream` mengabaikan baris `id:` (aman
  untuk penambahan); `toChatEvent` mengabaikan tipe tak dikenal.
- `web/src/store.ts`: `orderedTurnId` (pemilih jalur), `retryFallbackText`,
  `mergeOrderedReasoning`, `upsertTurnPart` (dari `web/src/lib/turnParts.ts`),
  `reattachActiveTurn`.
- `web/src/kit/ChatCanvas.tsx`: `OrderedAssistantParts` vs cabang legacy
  `ThinkingTimeline` + `raw.questions.map(TurnQuestionCard)`;
  `web/src/kit/TurnActivity.tsx::TurnToolGroup` merangkum dari
  `ToolCallInfo[]`.
- `web/src/api/types.ts::TurnPartContent` sudah punya `speech`, `summary`,
  `tool`, `tasks`, `job`, `question`, `approval`, `artifact`, `media`.
- MonoSaaS `server/web-proxy.ts`: allowlist `GET turns/{id}/stream`
  (`turn-stream-sse`), query string diteruskan, header yang diteruskan
  hanya `Accept`, `Content-Type`, `Range`, `If-Range`, `Cookie`, CSRF —
  **`Last-Event-ID` tidak diteruskan**.

## Goals / Non-Goals

**Goals**
1. Live render == reconnect render == reload render, dibuktikan otomatis
   (golden fold + Playwright replay `web/e2e`).
2. Satu model data (`Part` tertutup) dan satu fungsi `fold`.
3. Tidak ada event yang hilang diam-diam; resume deterministik.
4. HITL tidak menutup transport.
5. Data yang cukup untuk UI hybrid: status line, kartu task dipin,
   segmen aktivitas, artefak inline.

**Non-Goals**: B4 kebijakan retry core, B5 truncation recovery, B6
refactor `handle_model_result_input`, antrean pesan composer, perubahan
Waist-2, perubahan MonoSaaS selain bump pin.

## Decisions

### D1. Envelope dan tipe event (kontrak v2)

```ts
// SSE frame: `id: <seq>` (hanya event durable), `event: <type>`, `data: <TurnEnvelope JSON>`
type TurnEnvelope = { v: 2; turn_id: string; seq: number; ts: number; ev: TurnEv };

type TurnEv =
  | { type: "turn.status"; status: TurnStatus; reason?: ParkReason; error?: TurnError } // DURABLE
  | { type: "part.upsert"; part: Part }                                                 // DURABLE, idempotent by part.id
  | { type: "part.delta"; part_id: string; field: "text"; delta: string }               // EPHEMERAL
  | { type: "turn.activity"; activity: Activity }                                       // EPHEMERAL
  | { type: "resync"; status: TurnStatus; reason?: ParkReason; parts: Part[];
      activity?: Activity; draft?: { part_id: string; text: string } }                  // CONTROL

type TurnStatus = "queued" | "running" | "requires_action" | "completed" | "failed" | "interrupted";
type ParkReason = "approval" | "question" | "background_job";
type TurnError  = { code: string; message: string; detail?: string; upstream_status?: number };
type Activity   = { kind: "model" | "tool" | "waiting" | "retrying" | "queued";
                    label_key: string; tool_name?: string; part_id?: string;
                    since_ms: number; last_event_ms: number };
```

Aturan:
- `seq` monoton naik per turn, dimulai 1, **hanya** dikonsumsi oleh event
  durable (`turn.status`, `part.upsert`). Event ephemeral membawa `seq`
  = seq durable terakhir (tidak menaikkan) dan **tidak** diberi SSE `id:`,
  sehingga cursor klien selalu menunjuk event durable.
- `resync.seq` = seq durable terakhir yang tercakup snapshot.
- `part.upsert` terakhir untuk satu `id` adalah **autoritatif**; delta
  hanya optimisasi latensi dan boleh hilang.
- `turn.status` `requires_action` tidak terminal; terminal = `completed |
  failed | interrupted`.
- Pemetaan dari `TurnEvent` internal → envelope dilakukan di satu tempat
  (`TurnRecord::apply`), bukan di handler SSE. `Started` → `turn.status
  running`; `TurnExit` park → `turn.status requires_action`; `Done` →
  `turn.status completed|failed`; `Error` → `part.upsert notice(error)` +
  status `failed` bila terminal; `Delta` / `Thinking` → `part.delta`
  terhadap part `speech`/`reasoning` yang sedang berjalan; `Phase` →
  `turn.activity` (dan untuk `phase == "retry"` juga `part.upsert retry`).

### D2. Union `Part` (tertutup)

```ts
type PartBase = { id: string; seq: number; step: number;
                  status: PartStatus; incomplete_reason?: IncompleteReason;
                  t0: number; t1?: number };
type PartStatus = "running" | "done" | "error" | "incomplete";
type IncompleteReason = "cancelled" | "turn_failed" | "retried" | "length" | "filtered";

type Part = PartBase & (
  | { kind: "speech"; role: "opening" | "progress" | "final"; text: string }
  | { kind: "reasoning"; text: string; model_ms?: number }        // id "reasoning:<step>"
  | { kind: "summary"; text: string }                              // judul segmen/turn bila ada
  | { kind: "tool"; call_id: string; name: string; state: ToolState;
      args?: unknown; result?: unknown; is_error?: boolean; plugin_id?: string;
      approval_id?: string; label_i18n?: Record<string,string>;
      completed_label_i18n?: Record<string,string> }
  | { kind: "tasks"; tasks: Task[] }                               // id "tasks" (satu per turn)
  | { kind: "job"; job_id: string; state: "running" | "exited" | "lost";
      command?: string; exit_code?: number; output_preview?: string }
  | { kind: "question"; question: QuestionItem;
      state: "pending" | "answered" | "dismissed" | "expired" | "cancelled" }
  | { kind: "approval"; action_id: string;
      decision: "pending" | "approved" | "denied" | "expired" }
  | { kind: "artifact"; artifact_id: string; title: string; artifact_kind: string;
      version: number; inline?: { mime: string; eligible: boolean; bytes?: number } }
  | { kind: "media"; items: MediaItem[] }
  | { kind: "retry"; attempt: number; max?: number; reason: string; retry_at?: number;
      state: "waiting" | "resumed" | "exhausted" }
  | { kind: "notice"; level: "info" | "warn" | "error"; code?: string; text: string }
  | { kind: "metrics"; metrics: TurnMetrics }                    // id "turn.metrics" (D9)
);

type ToolState = "pending" | "running" | "awaiting_approval" | "completed"
               | "error" | "denied" | "cancelled";
```

- `seq` part = seq **upsert pertama** untuk id itu (posisi stabil);
  upsert berikutnya mengganti isi di tempat tanpa memindahkan posisi.
- `step` = indeks langkah model (wake/batch) untuk pengelompokan segmen.
- Rust: `enum PartKind` dengan `#[serde(tag = "kind", rename_all =
  "snake_case")]` dan `enum ToolState`; `Value` tak bertipe hilang dari
  jalur publik. String status bebas (`"done"`, `"ok"`, `"failed"`,
  `"approval_wait"`, dll.) dihapus di sumbernya: setiap produsen di
  `TurnDriver` langsung menyetel `ToolState`; tidak ada fungsi
  normalisasi.
- `job.state = "lost"` dipakai bila fold menutup turn tetapi job tidak
  punya event exit (lihat D3 aturan terminal).

### D3. Fungsi fold (sumber kebenaran tunggal)

```
fold(envs: &[TurnEnvelope]) -> TurnView { status, reason, error, parts: Vec<Part>, last_seq }
```

1. Urutkan input by `seq` (input dari log sudah terurut; fold tetap
   menolak/mengabaikan seq ≤ last_seq — idempotent terhadap duplikat).
2. `turn.status` → ganti status/reason/error.
3. `part.upsert` → bila id belum ada: sisipkan dengan `part.seq = env.seq`;
   bila ada: ganti seluruh isi kecuali `seq` asli.
4. `resync` → ganti seluruh view dengan snapshot.
5. `part.delta` → append ke `text` part id terkait **hanya di view live
   klien**; fold durable mengabaikannya (delta tidak dipersist).
6. Aturan terminal: saat status menjadi terminal, setiap part non-final
   (`running`, tool `pending|running|awaiting_approval`, question
   `pending`, approval `pending`, job `running`, retry `waiting`) diubah
   menjadi `incomplete` dengan `incomplete_reason = cancelled` (untuk
   `interrupted`) atau `turn_failed` (untuk `failed`); job → `lost`.
   Ini menutup U4 ("In progress" tersisa setelah gagal) di data, bukan
   heuristik UI.
7. Output: `parts` terurut by `(seq)`; `step` hanya untuk grouping.

Implementasi:
- Rust: `crates/web/src/turn_fold.rs` (modul baru, murni, tanpa I/O).
  `TurnRecord` menyimpan `log: VecDeque<TurnEnvelope>` (ring buffer
  durable, kapasitas `TURN_LOG_CAPACITY = 2048`) + `view: TurnView` yang
  di-update inkremental oleh fungsi `apply` yang **sama** dengan fold
  (fold = `iter().fold(TurnView::default(), apply)`).
- TS: `web/src/lib/turnParts.ts` menjadi `foldTurn` + `applyEnvelope` +
  `applyDelta`.
- Golden fixtures: `crates/web/tests/fixtures/turn-fold/*.json` berisi
  `{ envelopes, expected_view }`; dibaca oleh test Rust dan vitest. Paritas
  lintas bahasa = kedua sisi menghasilkan `expected_view` yang sama
  byte-for-byte setelah serialisasi kanonis (key terurut).
- Proptest: perluas `crates/web/tests/turn_state_machine_proptest.rs`:
  untuk urutan event acak, `fold(full_log) == view_inkremental ==
  fold(compact(full_log)) == fold(resume(after=k))` untuk semua k.

### D4. Persistensi dan riwayat

- `TurnTrace` = metadata turn (`turn_id`, `user_text`, waktu, error
  terminal) + `log: Vec<TurnEnvelope>` yang **dikompaksi**: untuk tiap
  part id hanya upsert terakhir, diberi `seq` = seq pertama id itu; plus
  `turn.status` terminal. `fold(compact(log)) == fold(log)` dijamin oleh
  D3 langkah 3 dan diuji proptest. Ukuran persist ≈ ukuran snapshot parts
  sekarang. Field `parts`, `assistant_text`, `reasoning`, `tool_calls`,
  `steps`, `bg_tasks`, `tasks` dihapus; tidak ada field versi.
- **Tidak ada data lama yang dibaca** (kebijakan owner, pra-rilis):
  `web_turn_traces.json` dan data chat staging/parity dihapus saat rollout
  (`qa/parity/run-parity.sh reset` + recreate data tenant MonoSaaS).
  Loader hanya mengenal format baru; tidak ada deteksi, skip, atau
  migrasi format lama.
- `merge_traces_into_messages` mengisi `message.parts` + `message.status`
  dari `fold(trace.log)`. **Turn yang masih aktif** di registry ditimpa
  dengan `registry.view(turn_id)` sehingga `GET /messages` selama turn
  berjalan sudah memuat parts (menutup akar T30).

### D5. Transport, resume, dan resync

- `sse.rs`: helper `sse_envelope(&TurnEnvelope)` menyetel `id` untuk
  event durable, `event` = `ev.type`.
- `GET /api/turns/{turn_id}/stream`:
  - Cursor: `?after=<seq>`; bila tidak ada, header `Last-Event-ID`
    (berguna untuk klien langsung; proxy MonoSaaS tidak meneruskannya,
    jadi kit MUST memakai `?after=`).
  - Algoritma reattach (menggantikan rekonstruksi sintetis):
    ```
    lock registry
    rec = turns[turn_id] (running atau tombstone) else 404
    rx  = rec.tx.subscribe()            // subscribe DI DALAM lock → tanpa celah
    if after is None or after == 0:      initial = [resync(rec.view, rec.draft)]
    elif after >= rec.log.front().seq-1: initial = rec.log.filter(seq > after)
                                          + [resync draft-only bila ada draft berjalan]
    else:                                initial = [resync(rec.view, rec.draft)]
    unlock; stream initial, lalu live dari rx dengan filter seq > last_sent
    ```
    Draft speech/reasoning yang sedang berjalan dikirim sebagai part
    `running` di dalam `resync` (snapshot menang atas delta).
  - `RecvError::Lagged(_)` di `turn_event_sse_stream` dan di forwarder
    antrean `chat_sse_response` → ambil `rec.view` terbaru, kirim
    `resync`, lanjut live dengan filter `seq > resync.seq`. Tidak ada
    `continue` diam-diam. Di P1 (sebelum envelope P4) event ini bernama
    `turn_resync {parts, seq}` pada format event saat itu; P4 menggantinya
    dengan `resync` (penggantian, bukan dua jalur).
- Klien (`web/src/api/client.ts` + store): simpan `last_seq` per turn
  dari `id:`/`envelope.seq`; reconnect selalu dengan `?after=<last_seq>`;
  `resync` mengganti view pesan seluruhnya.
- Putus koneksi ≠ cancel: cancel tetap lewat `POST
  /api/sessions/{place}/cancel` yang sudah ada.

### D6. HITL tanpa menutup stream (B3)

- `sse_event_closes_stream` hanya true untuk `turn.status` terminal.
  Park → `turn.status{requires_action, reason}`; part `approval`/
  `question`/`job` yang relevan sudah ada di view.
- Server boleh menutup koneksi idle (`STREAM_IDLE_CLOSE = 10 min` tanpa
  event durable; keep-alive komentar 15 s tetap) **tanpa** mengubah status
  turn; klien reconnect dengan `after`.
- Resolusi approval/pertanyaan tetap mengembalikan `turn_id`/`stream_url`
  (dipakai hanya bila stream klien sudah putus); klien yang streamnya
  masih terbuka tidak membuka stream kedua (dedupe per `turn_id`).
- Siklus hidup tertutup: pembatalan/hapus sesi/terminal turn men-settle
  setiap `question`/`approval` pending menjadi `cancelled`/`expired` via
  `part.upsert` (tidak ada kartu yatim).
- Core: sinyal park yang ada (`TurnExit` dengan `exit_reason`
  park) dipakai apa adanya; tidak ada perubahan di `crates/core`.

### D7. Kontrak UI-facing (murni fungsi dari `parts` + status)

Semua aturan berikut adalah fungsi murni di kit (`web/src/lib/turnView.ts`
atau `turnParts.ts`) agar hasilnya identik live dan reload:

- **Status line** (A5, T34): `statusLine(view, activity, now)` →
  `{icon, label_key, args, elapsed}`. Prioritas: `requires_action` →
  "Waiting for your approval/answer" / "Waiting for background job ·
  mm:ss" (selalu tampil, T34); `retry waiting` → "Retrying (n/max)";
  `turn.activity` terbaru (`tool` → label tool, `model` → "Thinking");
  bila `now - last_event_ms > 45 s` → varian "Still working, waiting for
  the model" + Stop. Server mengirim `turn.activity` saat fase berubah dan
  sebagai heartbeat tiap 15 s saat idle (dari `last_activity_at` di
  `TurnDriver`). Durasi "Thought for" = jumlah `reasoning.model_ms`,
  **tidak** termasuk waktu `requires_action` (U6).
- **Segmen aktivitas** (U2, T21, T33): `segments(parts)` — run
  berurutan part aktivitas (`reasoning`, `tool`, `job`, `retry`,
  `notice` non-error) di antara dua part `speech`/`question`/`approval`/
  `artifact`/`media` membentuk satu segmen. Ringkasan segmen = `summary`
  part dalam rentang itu bila ada, selain itu dihitung: jumlah per
  `ToolState` (`5 ✓ · 1 ✕ · 1 ⟳`), durasi `t0..t1`. Mode tampilan:
  bila turn punya ≤ 1 segmen dan ≤ 3 tool → satu header "Worked for Xs";
  selain itu header per segmen. Semua collapsed default; tool
  `system.interaction_request` dan `chat.send_media` disembunyikan bila
  ada part `question`/`media` dengan id sumber yang sama (U5).
- **Kartu task dipin**: selama status turn aktif non-terminal (termasuk
  `requires_action`), part `tasks` turn **aktif** dirender sticky di atas
  composer (collapsible ke `3/5 tasks`), dan **tidak** dirender di posisi
  alurnya; setelah terminal, dirender di posisinya sebagai ringkasan.
  Karena keputusan ini fungsi dari `(status, parts)`, reload saat turn
  berjalan menghasilkan kartu dipin yang sama.
- **Artefak inline** (B7, U7, T32): part `artifact` dengan
  `inline.eligible` dan `mime` ∈ {`text/html`, `image/svg+xml`,
  `image/*`, `video/*`} dirender inline di posisinya (iframe sandbox
  `allow-scripts` lazy, max-height + Expand, validasi `event.origin` +
  `event.source` untuk `postMessage`) **plus** kartu kecil
  Preview/Download. Refresh daftar artefak dipicu idempotent oleh upsert
  `(artifact_id, version)` baru, bukan efek samping `loadArtifacts()` di
  handler stream. Emisi `inline` berasal dari metadata generik artefak
  (MH-First; tidak ada logika plugin spesifik).
- **Kartu HITL**: `question` dan `approval` hanya dirender dari parts
  (A3); `raw.questions` dihapus dari renderer.

### D8. Breaking change dan rollout (tanpa mesin kompatibilitas)

- Kebijakan owner (pra-rilis): **tidak ada** jalur legacy, adaptor, dual
  path, opt-in versi, guard `api_version`/`kit_version_min`, maupun field
  turunan. Guard versi tidak diperlukan untuk kebenaran karena kit
  di-embed di binary yang sama dan MonoSaaS mem-pin keduanya dalam satu
  bump manifest.
- Event SSE lama (`turn_started`, `delta`, `reasoning`, `tool_call`,
  `turn_exit`, dll.) diganti envelope D1 dalam satu rilis (P4).
- `GET /messages`: pesan asisten = `{id, role, turn_id, status, parts,
  meta}`; field `reasoning`/`tool_calls`/`steps`/`bg_tasks`/`questions`
  dihapus.
- Data chat lama di-reset saat rollout (D4).
- Yang tidak berubah: tidak ada route baru untuk chat → allowlist MonoSaaS
  tetap (ekspor metrics operator tidak di-allow); Waist-2 tetap.
- Rollout: binary MH (dengan kit) dirilis; MonoSaaS bump pin kit +
  `deploy/runtime-manifest.json`, me-recreate container tenant, dan
  me-reset data chat staging/parity dalam rollout yang sama.
- Semua breaking change dicatat di `MonoHarness/CHANGELOG.md` →
  `## v0.1.0-rc.2 (unreleased)` → "Breaking changes".

### D9. Part `turn.metrics` (telemetri netral-perilaku)

Tujuan: setiap turn membawa ukuran yang bisa dipakai untuk menguji
hipotesis (change `experiment-driven-harness`) tanpa mengubah perilaku
turn. Part ini tidak dirender di alur chat (paling jauh tooltip di
toolbar pesan).

```ts
type TurnMetrics = {
  input_tokens: number;            // total token prompt TERMASUK bagian cached
  cached_input_tokens: number | null; // subset input yang dibaca dari cache; null = provider tidak melapor
  output_tokens: number;           // token keluaran TERMASUK reasoning bila provider menggabungkannya
  reasoning_tokens: number | null; // subset output untuk reasoning; null = tidak dilaporkan
  usage_unknown_calls: number;     // panggilan tanpa usage sama sekali (tidak diestimasi)
  model_calls: number;             // panggilan model (sukses + gagal) dalam turn
  retries: number;                 // jumlah part `retry` dengan state != exhausted
  tool_calls_ok: number;           // part tool state completed
  tool_calls_failed: number;       // part tool state error | denied | cancelled
  wall_ms: number;                 // t_terminal - t_started
  model_ms: number;                // Σ latency_ms ModelCallRecord
  waiting_user_ms: number;         // Σ durasi requires_action(approval|question)
  waiting_background_ms: number;   // Σ durasi requires_action(background_job)
  cost_usd: number | null;         // null bila harga tidak diketahui (tidak diestimasi)
  cost_source: "provider" | "price_table" | null;
  model_alias: string;             // alias/model yang diminta (ModelRequest.model)
  provider_route: string;          // route label MeteredModelProvider (mis. custom provider)
  effort: string | null;           // ReasoningEffort yang dikirim, null bila tidak ada
};
```

Definisi presisi token (normalisasi per dialek, sekali, di adaptor
provider yang membangun `TokenUsage`):
- Kanonis: `input_tokens` **termasuk** token cached;
  `cached_input_tokens ⊆ input_tokens`. Rasio cache hit = `cached /
  input` (hanya bila `cached` tidak null).
- Dialek OpenAI-compatible (`openai.rs`, termasuk custom provider seperti
  Palepale): `prompt_tokens` sudah melipat cached ke dalamnya, sehingga
  `input_tokens = prompt_tokens` dan `cached_input_tokens =
  prompt_tokens_details.cached_tokens` (path `usage_paths.cached_tokens`).
  Bila path tidak ada → `null`, bukan 0.
- Dialek Anthropic (`sse.rs`): `input_tokens` tidak termasuk cache;
  kanonis `input_tokens = input_tokens + cache_read_input_tokens +
  cache_creation_input_tokens`, `cached_input_tokens =
  cache_read_input_tokens`.
- `reasoning_tokens` dari `completion_tokens_details.reasoning_tokens`
  (OpenAI) atau setara; null bila tidak ada.
- Test tabel per dialek wajib (fixture JSON usage nyata).

Sumber data:
- Per panggilan: `ModelCallRecord` (`crates/reason/src/model/mod.rs`:
  `usage: Option<TokenUsage>` dengan `cached_tokens`,
  `reasoning_tokens`; `latency_ms`; `outcome`) yang sudah dicatat oleh
  `MeteredModelProvider::record_outcome` (`crates/gateway/src/provider.rs`).
  Saat ini `emit_persisted_usage` dikirim tanpa scope turn; change ini
  menambah `PreviewEvent::ModelCall { request_id, record, route_label,
  effort, cost_usd }` yang dipublikasikan lewat hub preview yang sama
  yang sudah memetakan request ke place (`subscribe_for_place`), sehingga
  `run_turn_driver` mengakumulasinya untuk turn aktif. Biaya: `cost`
  dari usage provider bila ada (`usage_paths.cost`), selain itu harga
  `model.prices.<id>`; bila keduanya tidak ada → `null` (selaras
  requirement "Cost Shown Only When a Price Is Known").
- Per turn: retry, tool, dan waktu tunggu diturunkan dari parts/status
  yang sama di log (bukan counter terpisah).

Fold dan persistensi:
- `TurnDriver` meng-upsert part `turn.metrics` setiap kali ada
  `ModelCall` dan sekali saat status terminal (nilai final `wall_ms`,
  waktu tunggu). Karena part durable, metrics ikut log terkompaksi, ikut
  `fold`, dan identik live vs reload.
- `GET /messages` mengembalikan part ini di `parts` seperti part lain.
- Ekspor: `GET /api/turns/metrics?since=<ms>[&soul_id=][&place=]` →
  `application/x-ndjson`, satu baris per turn terminal:
  `{turn_id, soul_id, place, started_at, finished_at, status, metrics}`,
  diurutkan `finished_at` naik. Route operator (auth owner); tidak
  dipakai kit dan tidak di-allow proxy MonoSaaS.
- Netral-perilaku: tidak ada keputusan core/turn yang membaca metrics.

## Rollout (setiap fase bisa dirilis sendiri, dengan test)

| Fase | Isi | Rekomendasi | Gate |
|---|---|---|---|
| P0 | Harness uji: golden fixture fold, hook Playwright replay `web/e2e` (live vs reload snapshot DOM `data-part-id`/`data-part-status`) | — | fixture + suite berjalan (boleh `test.fail` untuk skenario yang belum diperbaiki) |
| P1 | `seq` + ring buffer + SSE `id:` + `?after=`/`Last-Event-ID` + `turn_resync` pada `Lagged` (pada format event saat ini) | A1, A2 | cargo test lag/resume, vitest resync, e2e reload-mid-turn |
| P2 | `ToolState` tertutup (Rust+TS), kartu question/approval hanya dari parts, ringkasan grup dari union | A3, A6, T30, T33 | e2e dua Ask berurutan live==reload |
| P3 | Part `reasoning` + `retry` + `notice`; `turn.activity` + status line; hapus `retryFallbackText`, `mergeOrderedReasoning` | A4, A5, A7, T34 | e2e retry provider (mock) dan bg wait indicator |
| P4 | Kontrak envelope menggantikan event lama (breaking), `turn_fold.rs`, `TurnRecord::apply`, persist log terkompaksi, reset data lama, `/messages` dari fold + overlay registry | B1 | proptest paritas, golden lintas bahasa |
| P5 | Stream tidak ditutup saat park; idle close; settle kartu yatim | B3 | e2e approval/question/bg tanpa reconnect |
| P6 | Store/renderer satu jalur: `UiMessage{parts,status}`, hapus `orderedTurnId`, cabang `ThinkingTimeline` legacy, `raw.questions` | B2 | seluruh vitest kit + e2e live==reload |
| P7 | UI: segmen aktivitas, kartu task dipin, artefak inline | UI hybrid, B7 | e2e + screenshot desktop/mobile light/dark |
| P9 | Part `turn.metrics` + normalisasi token per dialek + ekspor JSONL (bisa langsung setelah P4) | D9 | test tabel dialek, fold metrics live==reload, ekspor NDJSON |
| P8 | Hapus kode mati, bump pin kit + `runtime-manifest.json` MonoSaaS + reset data, CHANGELOG "Breaking changes", docs sync | — | parity E2E MonoSaaS proxy |

Mulai P4, riwayat dari sebelum P4 tidak dirender (pra-v0.1.0); rollout
P4 dan P8 me-reset data staging/parity.

## Risks / Trade-offs

- **Ukuran memori log**: ring buffer 2048 envelope per turn aktif; part
  besar (output tool) sudah dipotong oleh `project_safe_detail`. Mitigasi:
  bila buffer penuh, entri tertua dibuang dan resume lama jatuh ke
  `resync` (benar, hanya kurang hemat).
- **Seq celah setelah restart proses**: registry in-memory hilang saat
  restart; turn running ikut berakhir (perilaku sekarang). Riwayat tetap
  dari trace. Tidak ada resume lintas restart — didokumentasikan.
- **Rollout lockstep**: kit dan binary yang tidak sepasang akan rusak.
  Mitigasi: kit di-embed di binary; MonoSaaS mem-pin keduanya dalam satu
  bump manifest; Production-Parity E2E sebelum rollout.
- **Riwayat chat lama hilang**: disengaja (pra-rilis, kebijakan owner).
  Reset data staging/parity terdokumentasi di rollout dan CHANGELOG.
- **Stream terbuka lama di belakang proxy**: proxy/ingress bisa memutus
  koneksi idle; ditangani oleh reconnect `after` + keep-alive 15 s.
- **Duplikasi Sonar**: fold Rust/TS sengaja paralel; jaga duplikasi di
  dalam masing-masing bahasa < 3% dengan helper bersama.

## Decisions Log (diputuskan 2026-12-18; owner mendelegasikan keputusan)

1. **Ganti sekaligus (breaking), tanpa opt-in `?v=2`.** Awalnya diusulkan
   opt-in, lalu owner menegaskan breaking change boleh karena belum
   v0.1.0. Kebijakan lanjutan owner: tidak ada jalur legacy maupun mesin
   kompatibilitas sama sekali (tanpa guard versi, tanpa skip/migrasi data
   lama). Penjaganya hanya rollout lockstep kit + image dan reset data.
2. **`TURN_LOG_CAPACITY = 2048` dan `STREAM_IDLE_CLOSE = 10 min`.** Isi
   2048 = 2× kanal broadcast (`TURN_CHANNEL_CAPACITY = 1024`). Hanya event
   durable yang masuk log, dan upsert mengulang id yang sama, jadi turn
   panjang pun jarang melampauinya. Kalau terlampaui, fallback-nya `resync`
   yang tetap benar. Keep-alive 15 s menjaga koneksi di belakang proxy, dan
   idle-close 10 menit hanya membersihkan koneksi yatim. Keduanya konstanta;
   tidak dibuat konfigurasi baru.
3. **Kartu task hanya dipin di place yang sedang terbuka.** Sidebar tetap
   memakai indikator running/waiting yang sudah ada dari
   `/api/events/stream`. Tidak ada ringkasan task di sidebar, supaya tidak
   ada sumber data kedua dan scope tidak melebar.
4. **Ambang chat vs agent memakai hitungan generik** (≤ 1 segmen dan
   ≤ 3 tool → satu header "Worked for Xs"). Ambang berbasis jenis tool
   akan mengikat kit ke nama capability plugin, dan itu melanggar
   MH-First/ALL-IS-PLUGIN. Nilainya konstanta kit
   (`AGENT_MODE_MIN_SEGMENTS`, `AGENT_MODE_MIN_TOOLS`) yang mudah disetel
   ulang setelah screenshot audit.
5. **MonoSaaS cukup `?after=`.** Query sudah diteruskan proxy, sehingga
   MonoSaaS tidak perlu diubah selain bump pin. `Last-Event-ID` tetap
   diterima MH untuk klien langsung, tetapi kit selalu mengirim `?after=`.
