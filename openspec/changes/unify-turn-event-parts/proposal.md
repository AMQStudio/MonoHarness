# Change: Unify Turn Event & Parts Model (live render == reload render)

## Why

Chat web MonoHarness hari ini menampilkan hal berbeda saat turn berjalan
(live) dibanding setelah halaman di-reload. Ini bukan sekumpulan bug
lepas, melainkan satu akar arsitektural (riset
`research/2026-12-18-turnloop-chat-ui-research.md` §1, §4 G1–G14):

- **Dua model data paralel.** `TurnRecord`/`TurnTrace`
  (`crates/web/src/turn_registry.rs`) menyimpan `parts` (ordered) DAN
  field legacy `reasoning`/`tool_calls`/`steps`/`bg_tasks`/`tasks`;
  flag `ordered` memilih jalur. Klien mengulang pola yang sama:
  `orderedTurnId` dan `retryFallbackText` di `web/src/store.ts`, renderer
  bercabang `raw.parts ? OrderedAssistantParts : ThinkingTimeline + kartu
  legacy` di `web/src/kit/ChatCanvas.tsx`.
- **Empat proyeksi berbeda** untuk hal yang sama: `TurnRecord::project`,
  `TurnRegistry::reattach` (event sintetis dari state, bukan log),
  `TurnRecord::to_trace`, dan `merge_traces_into_messages` /
  `apply_trace_to_assistant_msg` (`crates/web/src/routes.rs`).
- **Event hilang diam-diam.** `RecvError::Lagged(_) => continue` di
  `turn_event_sse_stream` dan di forwarder antrean `chat_sse_response`;
  SSE tidak punya `id:`/cursor sehingga resume tidak deterministik.
- **Stream ditutup saat park** (`is_park_exit_reason` /
  `sse_event_closes_stream`) untuk approval, pertanyaan, dan background
  job, memaksa klien reattach = kelas bug resume.
- **Reasoning dan retry di luar parts.** Reasoning digabung lewat
  `mergeOrderedReasoning`; retry provider hanya `Phase{phase:"retry"}`
  yang ditambal klien lewat `retryFallbackText`.
- **Status tool string bebas** (`TurnToolCall.status: Option<String>`,
  `normToolCallInfo`), sehingga ringkasan grup bisa menyesatkan.

Gejala nyata dari audit Wave 7 (`WAVE7-AUDIT-TASKS.md`): T30 kartu Ask
kedua tidak muncul live tetapi muncul setelah reload; T33 ringkasan
"Tool activity 6 Failed" padahal 5 sukses + 1 gagal; T34 tidak ada
indikator saat `waiting_background`; T21 aktivitas terpecah; T23/Remotion
`Thinking · Ns` berjalan ratusan detik tanpa progres nyata; retry provider
menimpa/menghapus teks. Audit UI/UX (`research/2026-12-18-uiux-audit.md`,
"Keputusan desain Mono (hybrid…)") juga membutuhkan data yang stabil
untuk kartu task yang dipin, segmen aktivitas, status line, dan artefak
inline — yang hanya mungkin bila live dan reload memakai data yang sama.

## What Changes

- **Kontrak event turn v2**: envelope `{turn_id, seq, ts, ev}` dengan
  `seq` monoton per turn sebagai SSE `id:`; event `turn.status`,
  `part.upsert` (durable, idempotent by id), `part.delta` (ephemeral),
  `turn.activity` (ephemeral), dan `resync` (snapshot penuh). Kontrak ini
  **menggantikan** event SSE lama dalam satu rilis (breaking, boleh karena
  belum v0.1.0). (A2, B1)
- **Satu fungsi `fold`** murni `events -> {status, parts}` di Rust, dengan
  port TypeScript yang lulus golden fixture yang sama; dipakai oleh
  registry live, reattach/resume, loader riwayat, dan klien. (B1)
- **Resume deterministik**: `GET /api/turns/{turn_id}/stream?after=<seq>`
  (+ header `Last-Event-ID` bila sampai) me-replay dari ring buffer; di
  luar buffer atau saat `Lagged` server mengirim `resync`. (A1, A2)
- **Union `Part` tertutup** termasuk `reasoning`, `tool` (status
  tertutup), `tasks`, `job`, `question`, `approval`, `artifact` (inline),
  `media`, `retry`, `notice`, `speech`, `summary`. (A3, A4, A6, A7, B7)
- **HITL tanpa menutup stream**: park =
  `turn.status{requires_action, reason}`; hanya status terminal yang
  menutup stream. (B3)
- **Status line berbasis aktivitas nyata** + heartbeat `turn.activity`
  menggantikan `Thinking · Ns` generik. (A5, T34)
- **Retry sebagai part**; `retryFallbackText` dan `mergeOrderedReasoning`
  dihapus. (A7, A4)
- **Hapus jalur legacy** di store/renderer setelah fold tersedia:
  `UiMessage` berbasis `parts`, satu renderer. (B2)
- **Part `turn.metrics` (telemetri netral-perilaku)**: satu part per turn
  yang di-fold dari log event (token input/cached/output/reasoning,
  jumlah panggilan model, retry, tool ok/gagal, `wall_ms`, `model_ms`,
  waktu tunggu user/background, `cost_usd`, alias model + rute provider,
  effort). Dipersist bersama turn, dikembalikan di `/messages`, dan bisa
  diekspor sebagai JSONL lewat `GET /api/turns/metrics?since=` untuk
  analisis eksperimen (dipakai change `experiment-driven-harness`).
- **Kontrak UI-facing**: aturan murni berbasis parts untuk kartu task yang
  dipin di atas composer, segmen aktivitas dengan ringkasan, dan artefak
  inline + kartu kecil.
- **Tanpa jalur legacy dan tanpa mesin kompatibilitas** (kebijakan owner,
  pra-rilis): data chat lama dihapus saat rollout dan tidak ada kode yang
  membacanya; tidak ada versioning/guard kontrak karena kit dan binary
  dirilis bersama.

### Non-goals / follow-up (di luar scope)

- B4 kebijakan retry/continue provider di core (klasifikasi
  retryable/terminal, backoff, `Retry-After`). Change ini hanya
  menampilkan retry yang sudah ada sebagai part.
- B5 pemulihan truncation (`max_tokens`/tool call terpotong, recovery
  thinking-only) di core.
- B6 memecah `handle_model_result_input` (`crates/core/src/turn/actions.rs`)
  dan indeks turn di `logical.rs`.
- Antrean pesan saat turn berjalan (composer "queue") — kecuali
  pengiriman ke place yang sibuk yang sudah ada (FIFO di
  `chat_sse_response`) tetap berjalan dan kini memakai envelope yang sama.
- Perubahan MonoSaaS selain bump pin `@monoharness/kit` +
  `deploy/runtime-manifest.json` (dan mengizinkan header
  `Last-Event-ID` bila diinginkan; tidak wajib karena `?after=` cukup).

## Impact

- **Spec**: `webui-first` (MODIFIED 2, ADDED 17), `hitl-governance`
  (ADDED 2), `model-purposes-and-usage` (ADDED 1). `waist2-protocol` **tidak berubah**.
- **Kode (implementasi nanti, bukan di change ini)**:
  `crates/web/src/turn_registry.rs`, `crates/web/src/routes.rs`
  (`TurnDriver`, `run_turn_driver`, `turn_event_sse_stream`,
  `chat_sse_response`, `turn_stream_handler`,
  `merge_traces_into_messages`), `crates/web/src/sse.rs`,
  `web/src/api/{client,types}.ts`, `web/src/lib/turnParts.ts` (menjadi
  fold TS), `web/src/store.ts`, `web/src/kit/{ChatCanvas,ThinkingTimeline,TurnActivity}.tsx`.
- **Batasan eksplisit**:
  - Protokol Waist-2 tidak berubah; core (`crates/core/src/turn/*`) hanya
    dibaca, sinyal park yang ada (`TurnExit`) dipakai apa adanya.
  - Riwayat yang dipersist sebelum change ini **tidak** dirender; data
    staging/parity (`web_turn_traces.json` + data tenant) di-reset saat
    rollout.
  - **Breaking change diizinkan** (pra-v0.1.0, keputusan owner
    2026-12-18): format event SSE dan bentuk pesan `/messages` berubah
    tanpa lapisan kompatibilitas. Kit (`web/src/kit`) dan binary MH
    dirilis bersamaan; MonoSaaS bump pin kit + `runtime-manifest.json`
    dalam rollout yang sama.
  - Setiap breaking change (kontrak event SSE, bentuk `/messages`, field
    yang dihapus, reset data) dicatat di `MonoHarness/CHANGELOG.md` bagian
    `## v0.1.0-rc.2 (unreleased)` → "Breaking changes" (task 8.3).
  - Allowlist proxy MonoSaaS (`server/web-proxy.ts`) tetap berlaku
    karena tidak ada route baru; resume memakai query `?after=` pada
    route `GET /api/turns/{id}/stream` yang sudah di-allow. Satu-satunya
    route baru adalah ekspor operator `GET /api/turns/metrics`, yang tidak
    dipakai kit dan tidak di-allow oleh proxy MonoSaaS.
  - MH-First: tidak ada fork di MonoSaaS; seluruh perilaku di MonoHarness
    + kit.
- **Dependensi**: melanjutkan `sessionless-turn-continuity` (satu identitas
  turn melewati approval/pertanyaan/background) — change ini memberi
  transport dan model data yang menjamin hal itu terlihat sama live dan
  reload.
- **Risiko utama**: ukuran log event dan rollout
  lockstep kit + image — dirinci di `design.md`.
