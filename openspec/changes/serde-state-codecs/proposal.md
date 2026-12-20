# Change: Codec biner berbasis serde (`postcard`) untuk event dan snapshot core

## Why

Saat ini `core` menulis dan memelihara ~5.000 baris kode codec biner manual (`BinWriter` / `BinReader` di `core::event`, `core::event::codec_percept`, `core::event::codec_turn`, `core::event::codec_governance`, `core::state::snapshot`, `core::expectations`, dan `core::working_memory`). Setiap penambahan atau penghapusan satu field pada `EventRecord` atau `CoreState` memaksa perubahan sinkron di fungsi encode, fungsi decode, nomor versi snapshot, dan uji paritas manual, serta menjadi sumber bug desinkronisasi yang mahal.

Di sisi lain, seluruh tipe `EventRecord`, `EventDetail`, `CoreState`, dan buku-buku turunannya sudah menurunkan `serde::Serialize` dan `serde::Deserialize`, dan crate `postcard` sudah tersedia di workspace `Cargo.toml`.

## What Changes

- Mengganti seluruh codec biner manual (`BinWriter`, `BinReader`, dan modul `codec_*` / `snapshot/*` manual) di `core` dengan serialisasi biner berbasis `serde` menggunakan **`postcard`** (sudah ada di workspace `Cargo.toml`, tanpa menambah dependensi baru).
- Mempertahankan pembingkaian header ringkas (magic bytes, nomor versi format, dan verifikasi integritas) di sekeliling payload `postcard` agar berkas korup atau beda versi ditolak secara eksplisit dengan `EventFormatError`.
- Menjaga determinisme dan stabilitas byte lintas proses: semua koleksi peta/himpunan pada tipe yang diserialisasi memakai struktur terurut (`BTreeMap` / `BTreeSet`), sehingga `replay_verify` dan hash snapshot tetap stabil byte-per-byte.
- Menghapus seluruh fungsi encode/decode manual di `core::event`, `core::state::snapshot`, `core::expectations`, dan `core::working_memory`.

## Impact

- **Crate & modul terdampak**: `core` (`event`, `event::codec_percept`, `event::codec_turn`, `event::codec_governance`, `state`, `state::snapshot`, `expectations`, `working_memory`, `replay`, `turn::open`), `store` (`forget` dan pemanggil `encode_snapshot` / `decode_snapshot`).
- **Spec terdampak**: `slim-core-harness`.
- **Breaking changes (kebijakan pra-rilis, tanpa migrasi — data lama di-reset)**:
  - Format biner berkas segmen event dan snapshot `CoreState` berubah total ke framing `postcard`. Data log event dan snapshot lama tidak dimigrasikan dan di-reset saat rollout.
  - Seluruh breaking change dicatat di `CHANGELOG.md` pada bagian `Breaking changes`.
