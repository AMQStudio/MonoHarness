# Design: Codec biner berbasis serde (`serde-state-codecs`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **Codec biner manual yang ada**:
   - `core::event` mendefinisikan `BinWriter`, `BinReader`, magic `MGEV`, serta dispatcher `encode_opt_detail` / `decode_opt_detail` yang memanggil `core::event::codec_percept`, `core::event::codec_turn`, dan `core::event::codec_governance`.
   - `core::state::snapshot` (`mod`, `core`, `books`, `tail`) mengodekan dan mendekodekan `CoreState` secara manual bidang demi bidang, dipanggil oleh `core::state::encode_snapshot` / `decode_snapshot`, `core::replay::replay_from_checkpoint`, `core::turn::open`, dan `store::forget`.
   - `core::expectations` dan `core::working_memory` masing-masing menyimpan ratusan baris helper encode/decode biner manual di atas `BinWriter` / `BinReader`.
   - Pengujian terkait: pengujian unit `core::state::snapshot`, `core::event::codec_governance`, `core::tests::it::gate_recall_c3`, `store::tests::store_suite`.

2. **Pilihan format biner**:
   - Awalnya direncanakan memakai `postcard`, namun tipe yang sudah ada (`EventDetail` dengan `#[serde(tag = "detail_kind")]`, `SimModelCondition` dengan `#[serde(tag = "kind", content = "model")]`, serta field `#[serde(skip_serializing_if = ...)]` pada `EventDetail`, `WorkingMemoryState`, `AttachmentHandle`, dll.) bergantung pada format *self-describing* (`deserialize_any`) dan juga diekspos sebagai JSON ke Web/API.
   - `rmp-serde` (MessagePack, `to_vec_named` / struct-as-map) dipilih sebagai dependensi workspace khusus `core` karena bersifat *self-describing*, kompak, cepat, deterministik untuk struktur terurut (`BTreeMap`/`BTreeSet`), dan menjaga seluruh atribut `serde` serta bentuk JSON yang ada tetap utuh. `store` tetap memakai `postcard` untuk kebutuhannya sendiri.

## Desain Target

### 1. Pembingkaian biner seragam
- **Event**: `[4-byte magic] [u16 format_version] [rmp_serde(EventRecord)]`.
- **Snapshot**: `[4-byte magic] [u16 format_version] [32-byte blake3 checksum] [rmp_serde(CoreState)]`.
- Jika magic tidak cocok, versi tidak cocok, checksum gagal, decode `rmp_serde` gagal, atau terdapat trailing bytes, decoder mengembalikan `EventFormatError::MalformedRecord` atau galat versi secara fail-closed.

### 2. Jaminan determinisme & stabilitas byte
- Audit seluruh field `EventRecord`, `EventDetail`, `CoreState`, dan seluruh buku turunannya (`ExpectationBook`, `EpisodeBook`, `SkillBook`, `WorkingMemoryState`, `BeliefBook`, `PerceptionLedger`) untuk memastikan tidak ada `HashMap` atau `HashSet` yang ikut diserialisasi — hanya `BTreeMap`, `BTreeSet`, `Vec`, dan tipe skalar.
- Normalisasi nilai float khusus (`-0.0` → `0.0`, tolak/bersihkan `NaN` sebelum serialisasi bila relevan) sehingga encode dua kali pada state yang identik selalu menghasilkan deretan byte yang identik.
- `core::replay` (`replay_verify`) memverifikasi bahwa replay dari log menghasilkan state yang byte-identik saat diserialisasi ulang.

### 3. Penghapusan kode manual
- Hapus `BinWriter`, `BinReader`, `core::event::codec_percept`, `core::event::codec_turn`, `core::event::codec_governance`, submodul snapshot manual (`core::state::snapshot::{core, books, tail}`), serta helper encode/decode manual di `core::expectations` dan `core::working_memory`.
- Pastikan tidak ada lapisan kompatibilitas untuk membaca format biner lama (kebijakan pra-rilis: data lama di-reset).
