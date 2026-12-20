# Design: Injeksi memori otomatis (`memory-auto-injection`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **Auto-recall dan rakitan konteks (`core::context`, `core::turn::context_emit`)**:
   - `AutoRecallTriggerState` di `core::context` (dipersist di `core::state` dan `core::state::snapshot::books`) melacak status pemicu auto-recall dan diinspeksi oleh `core::auto_recall_state` (diuji di `context_plan_c5` dan `render_tests`).
   - `assemble_full_context_plan` di `core::turn::context_emit` memanggil `core::recall::engine::run_recall` (yang sudah menegakkan proyeksi `VisibleScope` sebelum FOK/ranking/top-k) lalu merakit segmen `[RECALLED]` serta `[PLACE_TAIL]`.
   - `gateway::user_memory::UserMemoryStore` menyediakan blok `[SHARED USER MEMORY]` saat persiapan request di `gateway::provider`.

2. **Tool `memory.recall` yang diekspos ke model**:
   - `core::turn::context_emit::memory_recall` (`execute_memory_recall_act`, `parse_memory_recall_payload`) memproses aksi `memory.recall` yang dipanggil dari `core::turn::actions` (`handle_model_result_input`) dan `core::turn::context_emit`.
   - Nama tool `memory.recall` juga direferensikan di `reason::render` (dan golden prompts `golden_prompt.native_tools`, `golden_prompt.conversation`, `golden_prompt.tight_budget`), `valve::valve`, `valve::snapshot`, serta `web::routes::turn_driver`.

## Desain Target

### 1. Titik pemicu pengambilan (Retrieval Timing)
- `core::turn::context_emit` memicu `run_recall` hanya ketika:
  1. Awal giliran head akibat pesan masuk baru (`handle_percept_input` → giliran pertama).
  2. Awal tugas thread saat menerima brief tugas.
  3. Pesan baru tiba pada thread yang sedang aktif.
- Langkah lanjutan setelah eksekusi tool di dalam giliran yang sama (`handle_model_result_input` pasca-receipt tool) tidak memanggil `run_recall` ulang.

### 2. Kueri, filter audiens, ambang relevansi, dan deduplikasi
- Kueri `RecallQuery` disusun dari teks pesan terbaru atau task brief, digabung dengan judul tugas bila tersedia.
- `run_recall` di `core::recall::engine` menerapkan filter `VisibleScope` sebelum pemeringkatan hybrid FTS5 + vektor sehingga item lintas audiens tidak pernah ikut skor ataupun bocor (`Delta_NI = 0`).
- Item dengan `total_score` di bawah ambang relevansi minimum dibuang sebelum injeksi.
- Deduplikasi memeriksa himpunan `EventId` yang sudah hadir di konteks kerja saat ini (termasuk `[PLACE_TAIL]` dan injeksi memori sebelumnya dalam tugas yang sama) sehingga item yang sama tidak disuntikkan dua kali.

### 3. Append di akhir konteks dan skala jendela konteks
- Item memori yang lolos filter dirender sebagai pesan baru di bagian akhir konteks kerja aktif (membawa `event_id` masing-masing untuk sitasi/audit).
- Prefix prompt statis (definisi tool, Identity, aturan profil) tidak pernah dimodifikasi oleh hasil recall agar prompt cache tetap hit.
- Batas maksimum item yang disuntikkan dihitung sebagai fungsi monoton dari jendela konteks model aktif (nilai `context_window` dari registri model di `reason`/`gateway`), dibatasi oleh batas bawah dan atas yang wajar.

### 4. Penghapusan tool baca memori
- Hapus modul `core::turn::context_emit::memory_recall` dan cabang dispatch `memory.recall` di `core::turn::actions` serta `core::turn::context_emit`.
- Hapus definisi dan pengungkapan tool `memory.recall` (serta tool baca memori lainnya) dari `reason::render`, `valve::valve`, `valve::snapshot`, dan `web::routes::turn_driver`.
- Hapus state `AutoRecallTriggerState` yang hanya dibutuhkan untuk kontrol ulang-panggil tool `memory.recall`; pertahankan tracking ringan himpunan `EventId` yang sudah disuntikkan dalam konteks kerja aktif.

### 5. Pengujian acuan yang perlu diperbarui
- `core`: `gate_recall_c3`, `context_plan_c5`, pengujian unit di `core::recall::engine`.
- `reason`: `render_tests` dan berkas golden prompt (`golden_prompt.native_tools`, `golden_prompt.conversation`, `golden_prompt.tight_budget`).
- `valve`: pengujian unit `valve::valve` dan `valve::snapshot`.
