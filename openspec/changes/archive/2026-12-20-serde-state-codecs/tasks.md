# Tasks: serde-state-codecs

## 1. Ganti codec event dan snapshot dengan serde + postcard

- [x] 1.1 Tambahkan dependensi workspace `postcard` ke `core` dan audit seluruh tipe yang diserialisasi (`EventRecord`, `EventDetail`, `CoreState`, dan seluruh buku turunannya) agar bebas dari koleksi non-deterministik (`HashMap` / `HashSet`). Verifikasi: `cargo test -p monoharness-core`.
- [x] 1.2 Ganti encode/decode event di `core::event` dan hapus `BinWriter`, `BinReader`, `codec_percept`, `codec_turn`, serta `codec_governance`. Verifikasi: `cargo test -p monoharness-core && cargo test -p monoharness-store store_suite`.
- [x] 1.3 Ganti `encode_snapshot` / `decode_snapshot` di `core::state::snapshot` dengan framing header + checksum + `postcard`, lalu hapus submodul snapshot manual (`core`, `books`, `tail`) serta helper encode/decode manual di `core::expectations` dan `core::working_memory`. Verifikasi: `cargo test -p monoharness-core && cargo test -p monoharness-store store_suite`.

## 2. Verifikasi determinisme replay, dokumentasi, dan anggaran baris

- [x] 2.1 Tambahkan pengujian stabilitas byte lintas run dan fail-closed untuk payload korup/beda versi pada `core::replay` dan `core::state::snapshot`. Verifikasi: `cargo test -p monoharness-core replay`.
- [x] 2.2 Catat perubahan format biner event dan snapshot serta reset data lama di `CHANGELOG.md` bagian `Breaking changes`. Verifikasi: tinjau entri `CHANGELOG.md` dan `openspec validate serde-state-codecs --strict`.
- [x] 2.3 Jalankan seluruh eval gate (`eval-gates-and-line-budget`: privacy, recall, speak/silent, cost, line budget) bersama `bash scripts/ci-local.sh --full`. Verifikasi: semua gate lulus tanpa regresi.
- [x] 2.4 Konfirmasi anggaran baris produksi (`line budget`) turun signifikan (~5.000 baris di `core`). Verifikasi: laporan gate `line budget` menunjukkan penurunan bersih baris produksi pada crate `core`.
