# Change: Folding event turn hanya di klien web

## Why

Change aktif `unify-turn-event-parts` telah menyatukan kontrak envelope event turn dan union `Part`, tetapi masih mempertahankan dua mesin fold yang identik di dua bahasa: `web::turn_fold` (Rust) di server dan `web/src/lib/turnParts` (TypeScript) di klien, ditambah proyeksi `TurnView` serta persistensi trace terlipat di `web::turn_registry`. Server melipat event untuk reattach/riwayat, lalu klien melipat ulang event yang sama.

Duplikasi fold di server dan klien menambah baris kode di `crates/web`, memaksa pemeliharaan paritas golden fixture lintas bahasa, dan membuat server menyimpan state proyeksi UI yang seharusnya sepenuhnya dimiliki klien.

## What Changes

Koordinasi dengan change aktif `unify-turn-event-parts`: seluruh kontrak envelope event, union `Part` tertutup, HITL tanpa menutup stream, status line aktivitas, artefak inline, serta part metrik tetap berlaku dan tidak diduplikasi di sini. Yang tersisa setelah `unify-turn-event-parts` dan diselesaikan oleh change ini adalah:

- **Server hanya mengalirkan event**: server `web` menerbitkan dan menyimpan aliran event turn (termasuk delta streaming yang berbagi identitas event final), serta melayani replay/resume dari aliran event tersebut tanpa menjalankan fungsi `fold` maupun memelihara proyeksi `TurnView` di server.
- **Folding hanya di klien web**: `web/src/lib/turnParts` (`applyEnvelope` / `foldTurn`) menjadi satu-satunya implementasi fold untuk live stream, reattach/resume, dan pemuatan riwayat saat reload.
- **Hapus fold server-side**: hapus fungsi fold, `TurnView`, `compact`, dan bagian `web::turn_registry` serta `web::routes` yang hanya ada untuk melipat event atau menyimpan trace terlipat di server (`web_turn_traces.json`).

## Impact

- **Crate & modul terdampak**: `web` (`turn_fold`, `turn_registry`, `routes`, `routes::turn_driver`, `sse`), WebUI (`web/src/lib/turnParts`, `web/src/api/client`, `web/src/api/types`, `web/src/store`).
- **Spec terdampak**: `webui-first` (melanjutkan `unify-turn-event-parts` tanpa menduplikasi requirement-nya).
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Bentuk payload `/messages` dan mekanisme resume/reload tidak lagi mengirimkan objek `TurnView` terlipat dari server; klien menerima aliran event turn dan melipatnya sendiri. Berkas persistensi trace terlipat lama (`web_turn_traces.json`) dihapus dan data riwayat chat lama di-reset.
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
