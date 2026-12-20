# slim-core-harness Specification

## Purpose
Defines the minimal deterministic cognitive harness for MonoHarness V2, preserving safety, privacy, explicit commitments, self-echo filtering, and trace-pinned replay while retiring the 22 hand-crafted V1 cognitive mechanisms and 184-field `Prior`.

## Requirements

### Requirement: Minimal deterministic configuration replaces 184-field prior
The Core harness SHALL replace the V1 184-field disposition prior and 22-mechanism switch matrix with a compact structural configuration containing only deterministic operational bounds, replay seed, optional neural model reference, and debug toggles (such as `online_adaptation`).

#### Scenario: Startup with compact configuration
- **WHEN** the Core is initialized with a valid V2 structural configuration
- **THEN** startup succeeds without requiring any of the V1 22-mechanism salience, floor-cost, habituation, patience, or event-boundary weights

#### Scenario: Invalid configuration bounds fail loudly
- **WHEN** the Core is initialized with an out-of-range operational bound (such as negative daily budget or unsupported format version)
- **THEN** initialization fails with an explicit validation error rather than silently clamping

### Requirement: Hard deterministic invariants bypass neural scoring
The Core harness SHALL enforce privacy (`VisibleScope`), Valve doors (`inbound`, `context`, `action`), hard daily budget caps, explicit commitments and due prospective deadlines, self-caused echo filtering, and bit-clean `hard_forget` erasure (including episode centroids, `SkillBook` lessons/procedures, and `LessonEntry` audience gating) deterministically, independent of neural controller outputs.

#### Scenario: Private memory never leaks into neural features or context
- **WHEN** an event arrives in a place whose `VisibleScope` excludes a previously stored private event or private lesson
- **THEN** the excluded private event and private lesson are filtered out before both numeric feature extraction and context assembly, producing zero information leakage (`Delta_NI = 0`)

#### Scenario: Commitment or due deadline forces wake
- **WHEN** an incoming percept directly allocates a turn to the soul, continues an active chain, or triggers a due prospective commitment
- **THEN** the harness immediately routes to `Go` with reason `Commitment` without allowing the neural controller to suppress the wake

#### Scenario: Self-caused echo is suppressed deterministically
- **WHEN** an incoming percept matches an open action effect prediction from the soul's own receipt
- **THEN** the harness marks the percept as `SelfCaused` and does not invoke reasoning or neural gating

#### Scenario: Partial hard-forget clears residual episode centroids and scrubs SkillBook event references
- **WHEN** `EventKind::HardForget` erases one or more `target_event_ids` belonging to a multi-event episode or cited by stored lessons/procedures
- **THEN** any surviving partial episode clears or recomputes its `centroid` strictly from remaining non-erased events, and `SkillBook` scrubs or removes all lessons and procedures citing the erased `target_event_ids` or `target_actor_ids`

### Requirement: Model-agnostic numeric feature extraction
For every appraised percept, the Core harness SHALL construct a bounded, normalized numeric feature vector (`feature_schema_version = 2`: `32` scalars in `[0, 1]` = `18d` v1 core + `6d` repair + `4d` thread/actor + `4d` peer-agent, with `schema = 1` models slicing `0..18`, plus optional `10` modality channels) solely from opaque IDs, timestamps, counts, budget ratios, and post-`VisibleScope` metadata without inspecting raw text or word lists.

#### Scenario: Missing embeddings degrade gracefully
- **WHEN** an incoming percept carries no embedding vector
- **THEN** vector-dependent similarity features (`max_visible_mem_cos`, repair cosines, `max_active_thread_cos`) default to `0.0` and the harness still completes appraisal without error

#### Scenario: Non-finite sensor values are sanitized
- **WHEN** a modality channel or computed ratio yields `NaN` or `Inf`
- **THEN** the feature extractor substitutes the documented neutral finite value before invoking the neural controller

#### Scenario: Schema v2 repair, thread/actor, and peer-agent channels preserve `Delta_NI = 0`
- **WHEN** `extract_features_v2_from_state` computes the `32d` vector for a group percept while unrelated private DM memories, episodes, or soul replies exist in `CoreState`
- **THEN** all `32` channels match a state without those private items bit-for-bit, and indices `18..32` accurately reflect visible repair, active thread, actor reliability, and automated-peer state

### Requirement: Trace-pinned deterministic replay
Every gate decision recorded to the event log SHALL persist the neural controller's output scores, the `BLAKE3` digest of the loaded model artifact (or a neutral sentinel when absent), the feature schema version, and the final decision outcome. During log replay, the harness SHALL reconstruct state and decisions strictly from the recorded trace without requiring cross-OS bit-exact neural re-execution.

#### Scenario: Cross-OS log replay reproduces identical decisions
- **WHEN** an event log recorded on one platform is replayed on a different CPU architecture or operating system
- **THEN** every replayed decision matches the recorded outcome, reason, and state projection identically

#### Scenario: Record-first ordering preserved
- **WHEN** any percept arrives at the Core loop
- **THEN** the raw event record is durably appended to the event store before appraisal or action dispatch occurs

### Requirement: Waist-1 contract compatibility
The Slim Core harness SHALL preserve the Waist-1 persistence (`Store`) and policy (`Doors`) contracts so existing Gateway, Valve, Store, Reason, CLI, and Body crates operate without breaking protocol changes.

#### Scenario: Existing Valve doors enforce policy on Slim Core turns
- **WHEN** Gateway connects the deterministic Valve to Slim Core's `inbound`, `context`, and `action` doors
- **THEN** every Valve `Allow`, `Strip`, `Hold`, and `Refuse` verdict is enforced identically to V1

### Requirement: Canonical multi-capability procedure schema matching
During context assembly, the Core harness SHALL validate every active procedure's `capability_schema_hash` against the active capability catalog using canonical combined-digest matching (identical to procedure extraction) rather than comparing the combined digest against individual capability hashes.

#### Scenario: Multi-capability procedure passes freshness check when catalog matches
- **WHEN** an active procedure requires two or more capabilities whose combined canonical `BLAKE3` digest matches `capability_schema_hash`
- **THEN** context assembly retains the procedure as eligible for tool selection rather than counting it as stale

#### Scenario: Multi-capability procedure is excluded when any required capability schema drifts
- **WHEN** one of a multi-capability procedure's required capabilities changes schema hash or becomes inactive
- **THEN** context assembly excludes the procedure and increments `excluded_stale_procedures`

### Requirement: Vector-indexed consolidated gists
When sleep consolidation records a gist memory entry for an episode that has a valid normalized `centroid` embedding, the Core harness SHALL attach that centroid as an immediate `TaggedEmbedding` on the gist `MemoryEntry` so vector-partitioned recall can retrieve consolidated gists without waiting for an external re-embed round trip.

#### Scenario: Consolidated gist is retrievable by vector recall
- **WHEN** sleep consolidation writes a gist for an episode whose `centroid` is present in the active embedding partition
- **THEN** the stored gist `MemoryEntry` carries a non-empty `embeddings` vector matching the episode centroid and is eligible during vector-partitioned recall

### Requirement: Event-sourced online adaptation and social-outcome Go feedback
The Core harness SHALL apply `PlaceAdaptState` mutations strictly through event-log projection (`CoreState::apply_event`) so replay reconstructs adaptation state identically, and SHALL NOT reward `GateArm::Go` positively solely upon transport delivery (`ReceiptOutcome::Done`).

#### Scenario: Transport delivery does not prematurely reward Go
- **WHEN** a communicative action settles with `ReceiptOutcome::Done`
- **THEN** Core does not immediately apply a positive `GateArm::Go` reward on delivery alone, while non-fault `Failed` or `Refused` receipts still record bounded negative feedback

#### Scenario: Replay reproduces PlaceAdaptState bit-identically
- **WHEN** an event log containing online adaptation feedback events is replayed from scratch or from a snapshot plus trailing log
- **THEN** the reconstructed `PlaceAdaptState` for every place matches the live run bit-identically

### Requirement: Reproducible Markdown export of learned state
The CLI SHALL provide a zero-API offline command (`monoharness export-learning`) that replays the event log deterministically and exports learned state (`PlaceAdaptState`, `SkillBook` procedures and lessons, `BeliefBook`, and `EpisodeBook` gists) into a canonically ordered Markdown file with a `BLAKE3` audit digest, excluding private-audience items unless `--include-private` is explicitly passed and containing zero traces of `hard_forget`-erased events or actors.

#### Scenario: Repeated exports over the same log are bit-identical
- **WHEN** `monoharness export-learning --out <path>` is executed twice against the same store or `--log-json` input
- **THEN** both exported Markdown files are byte-for-byte identical and report the same `BLAKE3` digest

#### Scenario: Private-audience items are excluded by default and included only with explicit opt-in
- **WHEN** `monoharness export-learning` runs against a log containing both multi-party group items and private DM items
- **THEN** default invocation omits private-audience items from the Markdown output, while `--include-private` includes them with explicit `Audience` labels

#### Scenario: Hard-forgotten events and actors leave zero traces in Markdown export
- **WHEN** an event or actor has been erased via `EventKind::HardForget` and `monoharness export-learning --include-private` is run
- **THEN** zero bytes or identifiers from the erased event, actor, lesson, procedure, or gist appear in the exported Markdown file

### Requirement: Streaming 3W multi-topic disentanglement in EpisodeBook and place tail
`EpisodeBook` SHALL maintain up to `M = 6` active thread slots per `(PlaceId, CanonicalAudienceHash)` scope scored deterministically by `w_sem * cos(e_256, centroid) + w_who * actor_overlap + w_when * exp(-dt / tau)` with `reply_to`/`caused_by` fast-path and `EventId` tie-breaking, record `thread_id` on `PlaceHistoryEntry` and `MemoryEntry`, prioritize trigger-thread siblings in `[PLACE_TAIL]`, and update `actor_exchanges` across multi-party rooms (`audience.len() > 2`).

#### Scenario: Interleaved topics in one group room stay separated into distinct threads
- **WHEN** two interleaved discussions with orthogonal embeddings or disjoint participants occur concurrently in the same multi-party room
- **THEN** `EpisodeBook` assigns them to distinct active thread slots within `M <= 6`, stamps each entry's `thread_id`, and `[PLACE_TAIL]` prioritizes messages sharing the trigger's `thread_id`

#### Scenario: Group chat updates actor exchange statistics beyond dyadic audiences
- **WHEN** a percept arrives in a room whose audience has more than `2` non-soul participants
- **THEN** Core updates `actor_exchanges` for the sender so group familiarity and source-card closeness remain accurate

#### Scenario: Multi-slot episode state respects audience isolation and partial hard-forget
- **WHEN** two audiences share a `PlaceId` or `EventKind::HardForget` erases events from one thread slot
- **THEN** thread slots never merge across distinct `CanonicalAudienceHash` keys and erased threads/centroids are scrubbed completely

### Requirement: Continual chat memory recall modes, fade guards, three-timescale preference drift, and SkillForge UCB procedures
The Core harness SHALL support `RecallTimeMode { CurrentOnly, IncludeSuperseded }`, separate `recalled_event_ids` from `cited_event_ids`, enforce `max_fade_fraction` and durable preference anchor protection in `fade.rs` with audience-locked tier-2 rollups, support three-timescale `DomainId`-scoped `BetaCredence` drift preserving immutable `OwnerSigned` invariants, and rank `SkillBook` procedures via Bayesian UCB with a 4-state `SkillForge` lifecycle (`Trial -> Active -> Stable -> Retired`).

#### Scenario: RecallTimeMode controls visibility of superseded memories
- **WHEN** a memory entry has `superseded_by = Some(...)` and `run_recall` executes with `RecallTimeMode::CurrentOnly` versus `RecallTimeMode::IncludeSuperseded`
- **THEN** `CurrentOnly` excludes superseded entries while `IncludeSuperseded` returns them with `is_current = false` strictly post-`VisibleScope`

#### Scenario: Fade guard caps per-cycle pruning and protects durable preference anchors
- **WHEN** `select_fade_candidates` runs over a large set of low-activation memories including durable preference anchors
- **THEN** durable preference anchors are excluded from fading and the number of candidates released in one cycle never exceeds `max_fade_fraction` of eligible memories

#### Scenario: Three-timescale preference drift isolates domains and protects OwnerSigned invariants
- **WHEN** fast (`lambda_fast = 0.80/day`) chat-domain preference evidence arrives alongside slow (`0.98/day`) tool-domain beliefs and `OwnerSigned` `IdentityAnchor`/`principles`
- **THEN** chat-domain drift remains strictly scoped to its `DomainId` without altering tool-domain credences, and `OwnerSigned` `IdentityAnchor` and `principles` remain immutable (`lambda = 1.0`)

#### Scenario: Single-room multi-session chat procedures enter Trial and rank via Bayesian UCB
- **WHEN** a repeating procedure succeeds across `>= 2` distinct episodes within a single room (or across rooms)
- **THEN** `SkillBook` admits it in `ProcedureLifecycleState::Trial`, promotes it through `Active -> Stable` on corroborating receipts (or retires it on CUSUM/schema drift), and `select_tools_for_context` ranks eligible procedures deterministically by Bayesian UCB

### Requirement: Core Remains Capability-Agnostic (Architecture Invariant #3)
`monoharness-core` SHALL NOT branch on hardcoded capability ID strings such as `"chat.speak"` or `"approval.prompt"`. Pinning a communicative capability in static core slots and hiding gateway-internal primitives from model disclosure SHALL be driven by generic metadata flags declared on `CapabilityDescriptor` (owner-gated protocol addition).

#### Scenario: Core pins communicative capabilities via generic flag
- **WHEN** a plugin registers a capability with its communicative/static-core flag set under any capability ID (not necessarily `"chat.speak"`)
- **THEN** Core treats it identically without matching literal `"chat.speak"`

### Requirement: Gateway Remains Platform-Agnostic (Architecture Invariant #7)
`monoharness-gateway` SHALL NOT hardcode platform place prefixes (`"wa"`, `"tg"`) or platform display-name tables (`"WhatsApp"`, `"Telegram"`, `"Discord"`, `"Slack"`). Place-to-plugin attribution SHALL be resolved from `BodyRouter`'s registered place ownership, and plugin display labels SHALL come from plugin metadata with generic humanization fallback.

#### Scenario: Unknown adapter prefix resolves through `BodyRouter`
- **WHEN** an approval is held for a place owned by a custom adapter `body-matrix` (prefix `mx:`)
- **THEN** Gateway attributes the place to `body-matrix` via `BodyRouter` without requiring a hardcoded `"mx"` branch in `monoharness-gateway`

### Requirement: Core Modules Maintain Bounded Function Size and Format Compatibility
`monoharness-core` state projection (`apply_event`), event binary serialization (`MGEV`), snapshot serialization, and turn execution SHALL be organized into domain submodules with no runtime regression in binary format compatibility, replay determinism, or crate dependency boundaries (`core` depends only on `protocol`).

#### Scenario: Modularized `apply_event` and event codecs preserve golden replay equivalence
- **WHEN** `Core::open` replays an existing `hot.db` and snapshot produced before modularization
- **THEN** all decoded `EventRecord`s, replayed `CoreState` projections, and decision traces match bit-for-bit with zero divergence

### Requirement: Satu buku komitmen deterministik di core
`ExpectationBook` di `core` SHALL menjadi satu-satunya buku yang melacak semua item tunggu (jadwal berulang, pemicu event beserta kondisi, janji, persetujuan tertunda, pertanyaan ke pengguna, delegasi tunggu, pekerjaan latar, dan jadwal konsolidasi) dengan mempertahankan semantik `ExpectKind` (`Effect`, `Response`, `Wait`, `Promise`, `Goal`, `Monitor`, `PendingApproval`). Sistem SHALL NOT memelihara penyimpanan cron, daftar janji, atau peta tunggu paralel di `gateway` maupun `web`.

#### Scenario: Jadwal concierge disimpan dan dipicu dari ExpectationBook
- **WHEN** pengguna membuat jadwal berulang melalui concierge dengan zona waktu IANA
- **THEN** jadwal dicatat sebagai komitmen berulang di `ExpectationBook`, muncul pada daftar jadwal/pekerjaan, dan waktu bangun berikutnya dihitung oleh `ExpectationBook::next_due` tanpa berkas cron terpisah

#### Scenario: Pertanyaan dan janji dibaca langsung dari ExpectationBook
- **WHEN** klien WebUI memanggil daftar pertanyaan aktif atau janji terbuka
- **THEN** `web` mengembalikan proyeksi langsung dari `ExpectationBook` tanpa memindai ulang log event mentah dan tanpa peta pertanyaan terpisah

### Requirement: Buku komitmen bebas dari kalibrator statistik yang tidak dibaca keputusan
`ExpectationBook` SHALL NOT menyimpan struktur kalibrator atau statistik yang tidak digunakan oleh keputusan runtime (`WakeGateCalibrator`, `PlaceDistanceStats`, `ResponseLatencyTracker`). Jendela tunggu respons MUST menggunakan nilai latensi deklarasi body atau nilai default tetap.

#### Scenario: Jendela respons memakai deklarasi body secara deterministik
- **WHEN** `core` membuka ekspektasi `Response` untuk aksi komunikatif pada sebuah place
- **THEN** batas waktu respons ditentukan langsung dari `typical_latency_ms` deskriptor body atau default tetap tanpa memperbarui sketsa latensi maupun statistik jarak balasan

### Requirement: Pemicu konsolidasi tidur idle dan fallback malam 03:00 lokal
Konsolidasi tidur SHALL mempertahankan pemicu idle utama (diam minimal 5 menit dengan minimal 4 episode baru) serta kemampuan berhenti di batas episode saat pengguna tiba dan melanjutkan tanpa duplikasi. Jika soul tidak sempat tidur selama 24 jam dan masih terdapat episode yang belum dikonsolidasi, sistem MUST memicu fallback tidur pada pukul 03:00 waktu lokal soul. Bila tidak ada episode baru, konsolidasi SHALL NOT berjalan.

#### Scenario: Soul sibuk memicu fallback tidur pukul 03:00 waktu lokal
- **WHEN** sebuah soul terus aktif sehingga pemicu idle tidak terpenuhi selama 24 jam, terdapat episode yang belum dikonsolidasi, dan jam lokal soul mencapai 03:00
- **THEN** sistem memicu sesi konsolidasi tidur secara otomatis dan dapat berhenti di batas episode bila pengguna mengirim pesan

### Requirement: Konsolidasi tidur hemat biaya, transparan, satu sakelar, dan terisolasi per audiens
Konsolidasi tidur MUST memilih model aktif termurah, menegakkan batas biaya harian otomatis dengan menunda episode tersisa ke sesi berikutnya, mencatat satu entri log aktivitas per sesi (jumlah episode, token, biaya), dan hanya mengekspos satu sakelar hidup/mati tanpa setelan konfigurasi tambahan lainnya. Konsolidasi SHALL NOT menggabungkan episode atau gist lintas audiens.

#### Scenario: Batas biaya harian tercapai menunda sisa episode dan mencatat log aktivitas
- **WHEN** sesi konsolidasi tidur mencapai batas biaya harian setelah memproses sebagian episode
- **THEN** sesi berhenti di batas episode, episode tersisa ditunda ke sesi berikutnya tanpa duplikasi, dan satu entri log aktivitas tercatat dengan jumlah episode, token, dan biaya sesi tersebut

#### Scenario: Episode lintas audiens tidak pernah digabungkan saat tidur
- **WHEN** konsolidasi tidur memproses episode dari DM privat dan episode dari grup pada sesi yang sama
- **THEN** setiap episode dan gist hanya dikonsolidasikan di dalam audiens asalnya dan tidak pernah digabung lintas audiens

### Requirement: Codec biner event dan snapshot berbasis serde yang deterministik
Persistensi `EventRecord` dan snapshot `CoreState` di `core` MUST menggunakan serialisasi biner berbasis `serde` (`postcard`) dengan pembingkaian header magic, versi format, dan pemeriksaan integritas, tanpa codec biner manual bidang-demi-bidang. Serialisasi state yang sama MUST menghasilkan deretan byte yang identik lintas eksekusi dan replay deterministik MUST tetap stabil byte-per-byte.

#### Scenario: Roundtrip dan stabilitas byte lintas replay
- **WHEN** `core` menserialisasi urutan `EventRecord` dan snapshot `CoreState` menggunakan codec `postcard`, lalu melakukan replay deterministik dari log tersebut
- **THEN** hasil decode identik dengan state asal dan serialisasi ulang state hasil replay menghasilkan deretan byte dan hash BLAKE3 yang persis sama

#### Scenario: Format lama atau korup ditolak secara fail-closed
- **WHEN** decoder menerima payload dengan magic, versi format, atau checksum yang tidak cocok
- **THEN** decoder mengembalikan galat format secara eksplisit tanpa panik dan tanpa mencoba membaca parsial
