# Tasks: commitment-single-book

## 1. Bersihkan kalibrator di core ExpectationBook

- [ ] 1.1 Hapus `WakeGateCalibrator`, `ConditionVerdictRecord`, `PlaceDistanceStats`, `ContentMissReport`, dan `ResponseLatencyTracker` / `LatencySketch` dari `core::expectations`, `core::state`, serta pemanggilnya di `core::turn::inbound` dan `core::turn::context_emit`; gunakan `typical_latency_ms` body atau default tetap untuk jendela respons. Verifikasi: `cargo test -p monoharness-core expectations_c4`.

## 2. Satukan jadwal concierge, delegasi, pekerjaan, dan pertanyaan ke ExpectationBook

- [ ] 2.1 Pindahkan jadwal concierge di `gateway::concierge::schedule_manage` agar menulis dan membaca komitmen berulang di `ExpectationBook` lalu hapus penyimpanan berkas cron terpisah (`PersistedSchedule` store). Verifikasi: `cargo test -p monoharness-gateway concierge_tests`.
- [ ] 2.2 Proyeksikan delegasi tunggu (`gateway::owner::delegations`, `gateway::souls`) dan pekerjaan latar (`gateway::governance::jobs`) melalui `ExpectationBook` tanpa peta tunggu paralel. Verifikasi: `cargo test -p monoharness-gateway soul_isolation_tests`.
- [ ] 2.3 Arahkan rute `/api/promises`, `/api/jobs`, `/api/schedules`, dan `/api/questions` di `web::routes` ke proyeksi `ExpectationBook` dan hapus penyimpanan pertanyaan terpisah serta pemindaian event mentah `promises_from_events`. Verifikasi: `cargo test -p monoharness-web`.

## 3. Satukan catatan persetujuan menjadi satu rekaman

- [ ] 3.1 Hapus peta pending duplikat dari `valve::approvals::ApprovalManager` dan arahkan `gateway::governance::approvals` serta `web::routes::approvals` ke rekaman tunggal `ExpectKind::PendingApproval` di `ExpectationBook`, sambil mempertahankan verifikasi grant kriptografi dan pola UI kartu persetujuan. Verifikasi: `cargo test -p monoharness-valve valve_v2 && cargo test -p monoharness-gateway webui_first_tests`.

## 4. Dokumentasi, eval gate, dan anggaran baris

- [ ] 4.1 Catat perubahan breaking (reset snapshot `ExpectationBook`, penghapusan berkas cron concierge, penyelarasan proyeksi rute web) di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: tinjau entri `CHANGELOG.md` dan `openspec validate commitment-single-book --strict`.
- [ ] 4.2 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus tanpa regresi.
- [ ] 4.3 Konfirmasi anggaran baris produksi (`line budget`) turun dibanding baseline sebelum perubahan. Verifikasi: laporan gate `line budget` menunjukkan penurunan bersih baris produksi pada `core`, `valve`, `gateway`, dan `web`.
