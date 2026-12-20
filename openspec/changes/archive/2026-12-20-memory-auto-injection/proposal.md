# Change: Injeksi memori otomatis tanpa tool baca memori

## Why

Saat ini MonoHarness memadukan dua mekanisme recall memori yang tumpang tindih: auto-recall pada `core::turn::context_emit` (`AutoRecallTriggerState`) dan tool eksplisit `memory.recall` (`core::turn::context_emit::memory_recall`) yang diekspos ke daftar tool model di `reason::render`. Pengujian lintas keluarga model menunjukkan tool baca memori tidak andal (model sering lupa memanggilnya atau memanggilnya berulang-ulang di tengah langkah tool), sementara menyisipkan ulang blok memori di posisi tetap di tengah prompt merusak prompt cache.

Memori harus selalu diambil dan disuntikkan secara otomatis oleh runtime pada titik masuk pesan/tugas, bukan dipanggil sebagai tool oleh model.

## What Changes

- **Waktu pengambilan (retrieval timing)**: recall memori dijalankan otomatis hanya pada tiga titik: awal giliran head (pesan masuk), awal tugas thread (task brief), dan saat pesan baru masuk ke sebuah thread — tidak dijalankan ulang pada setiap langkah tool di dalam loop giliran yang sama.
- **Kueri dan filter audiens**: kueri dibentuk dari pesan terbaru atau task brief ditambah judul tugas (bila ada). Filter audiens (`VisibleScope`) diterapkan sebelum pemeringkatan (`Delta_NI = 0`).
- **Ambang relevansi dan deduplikasi**: hanya item di atas ambang relevansi yang disuntikkan; item yang sudah ada di konteks kerja aktif (misalnya sudah di tail percakapan atau sudah disuntikkan sebelumnya pada tugas yang sama) dilewati.
- **Append di akhir konteks kerja**: hasil recall beserta `event_id`-nya ditambahkan sebagai pesan baru di akhir konteks kerja tanpa mengubah prefix prompt statis agar prompt cache tetap hit.
- **Batas jumlah adaptif**: batas maksimum item yang disuntikkan diskalakan menurut jendela konteks model aktif, bukan batas tetap tunggal.
- **Penghapusan tool baca memori**: `memory.recall` dan seluruh tool baca memori dihapus dari daftar tool model, dispatcher aksi `core`, rendering prompt `reason`, dan aturan `valve`. Penulisan memori tetap hanya melalui alur Learning.

## Impact

- **Crate & modul terdampak**: `core` (`context`, `recall::engine`, `turn::context_emit`, `turn::context_emit::memory_recall`, `turn::actions`, `state`), `reason` (`render` dan golden prompts), `valve` (`valve`, `snapshot`), `web` (`routes::turn_driver`).
- **Spec terdampak**: `context-chronological-recall-and-hygiene`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Kemampuan/tool `memory.recall` dihapus dari kontrak daftar tool model dan dispatcher aksi `core`; rekaman snapshot `AutoRecallTriggerState` dan prompt golden berubah format sehingga data snapshot lama di-reset.
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
