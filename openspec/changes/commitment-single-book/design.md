# Design: Satu buku komitmen di core (`commitment-single-book`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **Buku inti (`core::expectations`)**:
   - `ExpectationBook` menyimpan `expectations: BTreeMap<EventId, ExpectationRecord>`, `deferred_acts`, `pending_classify`, serta tiga struktur statistik/kalibrator:
     - `WakeGateCalibrator` (`wake_gate`): `try_adopt_wake_gate_upper_band` hanya dipanggil oleh pengujian integrasi `core` (`expectations_c4`), tidak pernah dipanggil oleh runtime produksi. Pembacaan ambang hanya ada di `core::turn::inbound` (`process_free_text_conditions_on_percept`).
     - `PlaceDistanceStats` (`place_distances`): `evaluate_response_content` dipanggil dari `core::turn::inbound` hanya untuk mencatat event `ContentMiss`; tidak ada keputusan gate, aksi, atau penjadwalan yang membaca metrik ini.
     - `ResponseLatencyTracker` (`response_latency` + `LatencySketch` di `core::expectations::patience_sketch`): `estimate_window_ms` dipanggil dari `core::turn::context_emit` (`dispatch_action_and_open_predictions`) dan `core::turn::inbound` untuk menghitung batas waktu respons, padahal `CapabilityDescriptor` sudah membawa `typical_latency_ms` (`body_declared_ms`).
   - `ExpectKind` di `protocol::thought` sudah memiliki 7 varian lengkap (`Effect`, `Response`, `Wait`, `Promise`, `Goal`, `Monitor`, `PendingApproval`) yang dipakai di `core::context`, `core::expectations`, `core::event`, dan `core::ledger::sync_open_requests`.

2. **Jalur tunggu duplikat di luar `core`**:
   - **Jadwal concierge**: `gateway::concierge::schedule_manage` menyimpan `PersistedSchedule` lewat `load_schedules_sync` / `save_schedules_sync` dan diekspos oleh `list_persisted_schedules` ke `web::routes::promises` (`jobs_handler`) dan `web::routes::sessions`.
   - **Persetujuan rangkap**: `valve::approvals::ApprovalManager` menyimpan `pending`, `pending_actions`, `pending_taints`, `pending_embodied`. `gateway::governance::approvals` membungkusnya ke `PendingApprovalEntry` (`pending_approvals_with_router_for_soul`), dan `web::routes::approvals` (`approvals_list_handler`, `approval_resolve_handler`) membaca serta menyelesaikan dari sana, terpisah dari `ExpectKind::PendingApproval` di `ExpectationBook`.
   - **Delegasi**: `gateway::owner::delegations` (`delegations_submit`, `delegations_list`, `delegations_get`, `delegations_cancel`) dan `gateway::souls` (`SoulRegistry::tasks`) mengelola status delegasi tunggu di jurnal sendiri.
   - **Pekerjaan latar**: `gateway::governance::jobs` (`Jobs`) menyimpan daftar pekerjaan terpisah yang hanya dipanggil dari `gateway::owner` dan `gateway::governance`.
   - **Pertanyaan & janji di web**: `web::routes::questions` (`questions_list_handler`, `question_reply_handler`, `question_dismiss_handler`) menggabungkan `AppState.questions` dengan `owner.interactions()`; `web::routes::promises` (`promises_handler`) memindai event mentah lewat `promises_from_events`.

## Desain Target

### 1. Satu catatan per komitmen di `ExpectationBook`
- Semua item tunggu dicatat lewat event standar buku ekspektasi di `core` dan diproyeksikan deterministik ke `ExpectationBook::expectations`:
  - **Jadwal concierge & tidur**: `ExpectKind::Monitor` (atau `Promise`) dengan `RecurrenceSpec` dan zona waktu IANA. `gateway::concierge::schedule_manage` menerbitkan event komitmen ke `core` dan membaca daftar dari `ExpectationBook`; berkas cron terpisah dihapus.
  - **Persetujuan (approval)**: satu catatan `ExpectKind::PendingApproval` di `ExpectationBook` menyimpan metadata aksi, ringkasan, prompt manusia, `risk_tier`, dan `h_act`. `valve::approvals::ApprovalManager` tetap memverifikasi grant kriptografi BLAKE3-MAC, konsumsi sekali pakai, dan batas kuota anti-flood, tetapi tidak lagi memelihara salinan peta `pending` terpisah. `gateway::governance::approvals` dan `web::routes::approvals` membaca dan menyelesaikan langsung melalui satu rekaman di `core`. Kartu persetujuan di WebUI mempertahankan pola interaksi yang sama.
  - **Delegasi & pekerjaan latar**: status aktif delegasi antar-soul dan pekerjaan latar direpresentasikan sebagai `ExpectKind::Wait` / `ExpectKind::Goal` pada `ExpectationBook` sehingga timeout, pembatalan, dan pemulihan saat boot berjalan melalui satu mekanisme `next_due`.
  - **Pertanyaan ke pengguna & janji**: `web::routes::questions` dan `web::routes::promises` membaca proyeksi langsung dari `ExpectationBook` (tidak memindai ulang seluruh log event mentah dan tidak menyimpan peta pertanyaan duplikat di `AppState`).

### 2. Pemangkasan kalibrator di `ExpectationBook`
- Hapus `WakeGateCalibrator`, `ConditionVerdictRecord`, `PlaceDistanceStats`, `ContentMissReport`, serta `ResponseLatencyTracker` / `LatencySketch` dari `ExpectationBook` dan modul `core::expectations`.
- Jendela waktu tunggu respons memakai `typical_latency_ms` dari deskriptor body (atau default tetap di `core::turn::context_emit`).
- Pemeriksaan kondisi bebas-teks di `core::turn::inbound` memakai ambang kesamaan tetap tanpa kalibrator adaptif di buku ekspektasi.

### 3. Pengujian acuan yang perlu diperbarui
- `core`: `expectations_c4`, `context_plan_c5`, `learning_tck_c7`, pengujian unit di `core::expectations`.
- `valve`: `valve_v2`.
- `gateway`: `concierge_tests`, `soul_isolation_tests`, `webui_first_tests`.
- `web`: `web_tests` dan pengujian unit di `web::routes`.
