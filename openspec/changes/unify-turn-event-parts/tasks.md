# Tasks: unify-turn-event-parts

Konvensi verifikasi (berlaku di setiap task):
- Rust: `source "$HOME/.cargo/env" && cargo test -p monoharness-web <filter>`
  (+ `cargo clippy -p monoharness-web -- -D warnings`).
- Web: `cd web && npx tsc --noEmit && TZ=UTC npx vitest run <file>`.
- E2E: suite replay Playwright `web/e2e` (dibangun paralel). Asersi baku
  **live==reload**: snapshot DOM terurut `[data-part-id, data-part-kind,
  data-part-status]` dari pesan asisten diambil saat live (setelah turn
  settle) dan setelah `page.reload()`; keduanya MUST identik. Ditambah
  **reattach**: putus jaringan mid-turn → reconnect → snapshot identik
  dengan run tanpa putus.
- Gate fase: `bash scripts/ci-local.sh --fast` per task, `--full` +
  Production-Parity E2E sebelum commit fase (aturan repo).
- Nama test di bawah adalah test BARU yang dibuat oleh task tersebut
  kecuali disebut sudah ada.

## 0. P0 — Harness uji (tanpa perubahan perilaku)

- [ ] 0.1 Buat `crates/web/tests/fixtures/turn-fold/` dengan format
      `{ envelopes, expected_view }` + README singkat format; satu fixture
      per skenario: `two-questions`, `approval`, `bg-job`, `provider-retry`,
      `artifact-inline`, `cancelled-mid-tool`, `failed-with-tasks`.
      Verifikasi: fixture tervalidasi JSON schema di test
      `turn_fold_fixtures_parse`.
- [ ] 0.2 Tambah atribut `data-part-id`/`data-part-kind`/`data-part-status`
      pada node part di `OrderedAssistantParts` (atribut saja). Verifikasi:
      `TZ=UTC npx vitest run src/kit/ordered-turn.test.tsx`.
- [ ] 0.3 Tambah helper `web/e2e` `snapshotParts(page)` + `expectLiveEqualsReload`
      dan spesifikasi skenario T30 (dua Ask berurutan) serta reload-mid-turn,
      ditandai `test.fail()` sampai fase yang memperbaikinya.
      Verifikasi: `npx playwright test web/e2e/turn-replay.spec.ts` berjalan.

## 1. P1 — Seq, cursor, resync (A1, A2; pada format event saat ini)

- [ ] 1.1 `TurnRecord`: field `next_seq` + `log: VecDeque<(u64, TurnEvent)>`
      (kapasitas `TURN_LOG_CAPACITY`), seq hanya untuk event durable.
      Verifikasi: `cargo test -p monoharness-web turn_registry_assigns_monotonic_seq`.
- [ ] 1.2 `sse.rs`: varian `sse_event` yang menyetel `id:`; `TurnEvent::to_sse_event`
      menerima seq opsional. Verifikasi: `cargo test -p monoharness-web sse_event_sets_id_for_durable_only`.
- [ ] 1.3 `TurnRegistry::parts_snapshot(turn_id)` + event `turn_resync{parts, seq}` (diganti `resync` di P4).
      Ganti `Lagged(_) => continue` di `turn_event_sse_stream` DAN forwarder
      antrean `chat_sse_response` dengan emisi `turn_resync`.
      Verifikasi: `cargo test -p monoharness-web lagged_receiver_emits_resync`
      (kanal kecil, banjiri event, assert resync + tidak ada part hilang).
- [ ] 1.4 `turn_stream_handler`: terima `?after=<seq>` dan header
      `Last-Event-ID`; replay dari log bila tercakup, selain itu resync;
      `subscribe()` di dalam lock. Verifikasi:
      `cargo test -p monoharness-web reattach_after_seq_replays_exact_tail` +
      `reattach_out_of_buffer_falls_back_to_resync`; test lama
      `turn_registry_replays_snapshot_and_expires_tombstone` dan
      `ordered_parts_upsert_in_place_and_replay_chronologically` tetap lulus.
- [ ] 1.5 Klien: `readSseStream` membaca `id:`; store menyimpan `last_seq`
      per turn; `reattachActiveTurn` memakai `?after=`; handler
      `turn_resync` mengganti `message.parts`. Verifikasi:
      `TZ=UTC npx vitest run src/store-stream.test.ts` (kasus baru resync &
      resume-after).
- [ ] 1.6 Verifikasi proxy MonoSaaS: query `?after=` diteruskan pada route
      `turn-stream-sse` (tanpa perubahan kode MonoSaaS). Verifikasi: e2e
      reload-mid-turn lewat proxy parity lulus (hapus `test.fail`).

## 2. P2 — Status tool tertutup + kartu HITL dari parts (A3, A6)

- [ ] 2.1 Rust `enum ToolState`; `TurnToolCall.status` bertipe enum dan
      setiap produsen di `TurnDriver` menyetelnya langsung (string bebas
      dihapus, tanpa fungsi normalisasi). Verifikasi:
      `cargo test -p monoharness-web tool_state_set_by_driver_transitions`.
- [ ] 2.2 TS `ToolState` union di `api/types.ts`; `normToolCallInfo` tidak
      lagi menebak status (memakai nilai server apa adanya). Verifikasi: `npx tsc --noEmit` + vitest
      `src/kit/wave-bugs-gaps.test.tsx`.
- [ ] 2.3 `TurnToolGroup`: ringkasan dari union (`5 ✓ · 1 ✕ · 1 ⟳`, i18n en/id),
      tanpa label "N Failed" untuk total (T33). Verifikasi: vitest kasus
      campuran status.
- [ ] 2.4 `ChatCanvas`: hapus cabang `!raw.parts && raw.questions` untuk pesan
      ber-parts; semua `question`/`approval` dari parts. Pastikan
      `QuestionAsked` kedua menghasilkan part baru live (T30). Verifikasi:
      vitest `ordered-turn.test.tsx` ("two sequential questions render two
      cards") + e2e `two-questions` live==reload (hapus `test.fail`).

## 3. P3 — Reasoning, retry, activity (A4, A5, A7)

- [ ] 3.1 Server: part `reasoning:<step>` di-upsert (status running→done,
      `model_ms`) dari `PreviewEvent::Reasoning`/`TurnEvent::Thinking`;
      delta reasoning dikirim sebagai delta part. Verifikasi:
      `cargo test -p monoharness-web reasoning_part_per_step_upserts_in_place`.
- [ ] 3.2 Server: `phase == "retry"` → part `retry{attempt,max,reason,state}`
      + draft speech berjalan di-upsert `incomplete(retried)`; konten
      committed tidak disentuh. Verifikasi:
      `cargo test -p monoharness-web retry_part_preserves_committed_speech`.
- [ ] 3.3 Server: event `activity` (menjadi `turn.activity` di P4) saat fase berubah +
      heartbeat 15 s saat idle dari `TurnDriver.last_activity_at`.
      Verifikasi: `cargo test -p monoharness-web idle_turn_emits_activity_heartbeat`
      (tokio paused time).
- [ ] 3.4 Klien: hapus `retryFallbackText` dan `mergeOrderedReasoning`; render
      reasoning/retry dari parts. Verifikasi: vitest `store-stream.test.ts`
      (retry tidak menghapus teks committed; tidak ada duplikasi preamble).
- [ ] 3.5 Kit: `statusLine()` murni + komponen status line (logo Mono +
      aktivitas + timer; `Waiting · mm:ss` untuk `waiting_background`, T34;
      varian >45 s tanpa event). Durasi "Thought for" = Σ `model_ms` (U6).
      Verifikasi: vitest `statusLine` table test + e2e `bg-job` (indikator
      selalu tampil) dan `provider-retry` (mock provider 5xx sekali).

## 4. P4 — Kontrak envelope + fold tunggal (B1, breaking)

- [ ] 4.1 `crates/web/src/turn_fold.rs`: tipe `TurnEnvelope`, `TurnEv`,
      `Part` (serde tagged), `TurnView`, `apply`, `fold`, `compact`.
      Verifikasi: `cargo test -p monoharness-web turn_fold_golden` (semua
      fixture P0).
- [ ] 4.2 `TurnRecord::apply` menggantikan `project`/field state paralel;
      `view` inkremental = `fold(log)`. Verifikasi: perluas
      `crates/web/tests/turn_state_machine_proptest.rs`
      (`fold_full == incremental == fold_compact == fold_resume_after_k`).
- [ ] 4.3 Ganti semua event SSE turn (stream kirim pesan dan
      `GET /api/turns/{id}/stream`) dengan envelope; hapus
      `to_sse_event` lama. Verifikasi:
      `cargo test -p monoharness-web send_and_reattach_streams_fold_to_same_view`.
- [ ] 4.4 `TurnTrace` = metadata + log terkompaksi; hapus field `parts`,
      `assistant_text`, `reasoning`, `tool_calls`, `steps`, `bg_tasks`,
      `tasks` (tanpa field versi).
      Verifikasi: `cargo test -p monoharness-web trace_v2_roundtrip_equals_live_view`.
- [ ] 4.5 `merge_traces_into_messages` memakai `fold(trace.log)` + overlay
      `registry.view` untuk turn aktif; `/messages` mengembalikan
      `{status, parts}` dan menghapus field lama. Tidak ada kode yang
      membaca format trace lama. Verifikasi:
      `cargo test -p monoharness-web messages_include_parts_for_running_turn`.
- [ ] 4.6 TS `foldTurn`/`applyEnvelope`/`applyDelta` di `web/src/lib/turnParts.ts`
      membaca fixture golden yang sama. Verifikasi:
      `TZ=UTC npx vitest run src/lib/turnParts.test.ts`.
- [ ] 4.7 Klien mengonsumsi envelope (parser + store). Verifikasi: seluruh e2e replay live==reload +
      reattach.

## 5. P5 — HITL tanpa menutup stream (B3)

- [ ] 5.1 `sse_event_closes_stream` hanya untuk status terminal; park →
      `turn.status requires_action`; idle close 10 menit tanpa ubah status.
      Verifikasi: `cargo test -p monoharness-web v2_park_keeps_stream_open`
      + `idle_close_does_not_change_turn_status`.
- [ ] 5.2 Settle kartu yatim: cancel/hapus sesi/terminal → question/approval
      pending menjadi `cancelled`/`expired` via upsert. Verifikasi:
      `cargo test -p monoharness-web pending_hitl_parts_settle_on_terminal`.
- [ ] 5.3 Store: tidak membuka stream kedua setelah approve/answer bila
      stream masih terbuka (dedupe per `turn_id`). Verifikasi: vitest
      `store-stream.test.ts` + e2e `approval`, `two-questions`, `bg-job`
      tanpa reconnect (assert jumlah request stream = 1).

## 6. P6 — Satu jalur store/renderer (B2)

- [ ] 6.1 `UiMessage` = `{id, role, turn_id, status, parts, meta}`; turunan
      (`reasoning`, `tool_calls`, `steps`, `bg_tasks`, `questions`) via
      selector bila masih dibutuhkan komponen. Verifikasi: `npx tsc --noEmit`.
- [ ] 6.2 Hapus `orderedTurnId` dan cabang non-ordered di `store.ts`.
      Verifikasi: vitest `store-stream.test.ts`, `store-sidebar.test.ts`.
- [ ] 6.3 `OrderedAssistantParts` satu-satunya renderer; hapus cabang
      legacy `ThinkingTimeline`/`LiveTurnActivity` di `ChatCanvas`.
      Verifikasi: seluruh `src/kit/*.test.tsx` (perbarui test yang
      mengandalkan jalur legacy) + e2e replay penuh.

## 7. P7 — UI hybrid dari parts

- [ ] 7.1 `segments(parts)` murni + header "Worked for Xs" / header per
      segmen, collapsed default, sembunyikan tool duplikat
      (`system.interaction_request`, `chat.send_media`). Verifikasi: vitest
      table test `segments` + e2e live==reload.
- [ ] 7.2 Kartu task dipin di atas composer selama turn aktif; pindah ke
      posisi alur saat terminal. Verifikasi: vitest + e2e reload-mid-turn
      (kartu tetap dipin) + screenshot desktop/mobile.
- [ ] 7.3 Part `artifact` dengan `inline` (metadata generik) + render inline
      sandbox (validasi `origin`+`source`) + kartu kecil; hapus efek samping
      `loadArtifacts()` di handler stream. Verifikasi: vitest + e2e
      `artifact-inline` + cek Sonar S2819.

## 9. P9 — Part `turn.metrics` (D9; dikerjakan setelah P4, sebelum P8)

- [ ] 9.1 Normalisasi `TokenUsage` kanonis per dialek (`openai.rs`,
      `sse.rs`): `input_tokens` termasuk cached, `cached_tokens` subset
      atau `None` bila tidak dilaporkan. Verifikasi:
      `cargo test -p monoharness-reason usage_normalization_per_dialect`
      (fixture OpenAI-compatible/Palepale + Anthropic).
- [ ] 9.2 `PreviewEvent::ModelCall` dari `MeteredModelProvider::record_outcome`
      (route label, effort, cost dari provider atau `model.prices`, `None`
      bila tidak diketahui). Verifikasi:
      `cargo test -p monoharness-gateway metered_call_publishes_place_scoped_usage`.
- [ ] 9.3 `TurnDriver` mengakumulasi dan meng-upsert part `turn.metrics`
      (per panggilan + final saat terminal; waktu tunggu dari
      `requires_action`). Verifikasi:
      `cargo test -p monoharness-web turn_metrics_fold_matches_calls_and_waits`
      + golden fixture `metrics` di `turn-fold/`.
- [ ] 9.4 `GET /api/turns/metrics?since=` NDJSON (auth owner). Verifikasi:
      `cargo test -p monoharness-web turn_metrics_export_ndjson_since`.
- [ ] 9.5 Kit: part `metrics` tidak dirender di alur (opsional tooltip
      toolbar); e2e live==reload tetap identik. Verifikasi: vitest +
      e2e replay.

## 8. P8 — Bersih-bersih dan rollout lockstep

- [ ] 8.1 Hapus kode mati yang tersisa (`build_turn_steps`,
      `thinking_marks`, `project`). Verifikasi:
      `cargo clippy --workspace -- -D warnings`; full CI.
- [ ] 8.2 MonoSaaS: bump pin `@monoharness/kit` + `deploy/runtime-manifest.json`
      dalam rollout yang sama dengan image MH (tanpa perubahan perilaku SaaS;
      allowlist tidak berubah) + reset data chat staging/parity
      (`qa/parity/run-parity.sh reset`, data tenant di-recreate).
      Verifikasi: Production-Parity E2E lewat
      proxy nyata + recreate container tenant.
- [ ] 8.3 Buat `MonoHarness/CHANGELOG.md` (belum ada) dengan bagian
      `## v0.1.0-rc.2 (unreleased)` → `### Breaking changes` yang mencatat:
      kontrak event SSE turn baru (envelope `seq`, `turn.status`,
      `part.upsert`, `part.delta`, `turn.activity`, `resync`; event lama
      dihapus), bentuk `/messages` baru (`{status, parts}`), field yang
      dihapus (`reasoning`, `tool_calls`, `steps`, `bg_tasks`, `questions`
      di pesan; field lama `TurnTrace`), stream tidak lagi ditutup saat
      park, reset data chat (`web_turn_traces.json`) saat rollout, dan
      definisi kanonis `input_tokens` (termasuk cached) yang baru.
      Verifikasi: review isi terhadap `design.md` D1, D4, D6, D8.
- [ ] 8.4 Docs sync: `openspec` archive, `docs/`, MonoDocs EN/ID
      (kontrak event turn, resume, HITL).

## Keputusan desain (diputuskan 2026-12-18, didelegasikan owner)

Rinciannya ada di `design.md` § Decisions Log. Ringkasnya:
1. Breaking, tanpa opt-in: envelope menggantikan event lama di P4 (pra-v0.1.0). Tanpa jalur legacy dan tanpa mesin kompatibilitas: tidak ada guard versi, data lama di-reset saat rollout tanpa kode pembaca, dan semua breaking change dicatat di CHANGELOG (task 8.3).
2. Ring buffer 2048 envelope/turn dan idle-close 10 menit dipakai sebagai konstanta.
3. Kartu task hanya dipin di place yang sedang terbuka. Sidebar cukup indikator running/waiting yang sudah ada.
4. Ambang chat vs agent (≤ 1 segmen dan ≤ 3 tool) memakai hitungan generik sebagai konstanta kit.
5. MonoSaaS cukup `?after=`. `Last-Event-ID` tidak diteruskan.
