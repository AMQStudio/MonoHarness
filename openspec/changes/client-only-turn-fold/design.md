# Design: Folding event turn hanya di klien web (`client-only-turn-fold`)

## Konteks Implementasi Saat Ini (Temuan CodeGraph)

1. **Mesin fold ganda**:
   - Di server Rust: `web::turn_fold` mendefinisikan `TurnEnvelope`, `TurnEv`, `Part`, `PartBody`, `TurnView`, `apply`, `fold`, dan `compact`. `web::turn_registry` memakai `TurnView` untuk memelihara state terlipat live, menyusun event `resync`, dan mempersistasikan trace terlipat. `web::routes` menggabungkan trace terlipat tersebut ke respons `/messages`.
   - Di klien TypeScript: `web/src/lib/turnParts` mendefinisikan `applyEnvelope`, `applyFrame`, dan `foldTurn` yang dipakai oleh `web/src/store` serta diuji di `turnParts.test.ts` dan `ordered-turn.test.tsx`.

2. **Batas terhadap `unify-turn-event-parts`**:
   - `unify-turn-event-parts` menetapkan kontrak envelope berurutan (`seq`), union `Part` tertutup, `turn.status`, `part.upsert`, `part.delta`, `turn.activity`, HITL tanpa menutup stream, dan part `metrics`.
   - Change ini tidak mengubah semantik part atau UI tersebut; change ini menghapus sisi fold Rust di server sehingga tanggung jawab server menyusut menjadi penerbit, penyimpan, dan pengirim aliran event turn.

## Desain Target

### 1. Peran server `web` (stream & replay event saja)
- `web::routes::turn_driver` menerbitkan envelope event turn ke log event dan ke kanal SSE aktif.
- Event delta streaming (`part.delta`) selalu membawa identitas event/part yang sama dengan event finalnya (`part.upsert`) sehingga klien dapat menimpa atau menutup konten secara idempoten.
- `web::turn_registry` disederhanakan menjadi registri turn aktif yang hanya menyimpan metadata status liveness, kanal broadcast SSE, dan buffer/referensi urutan event untuk replay `GET /api/turns/{turn_id}/stream?after=<seq>`.
- Saat klien tertinggal di luar buffer atau melakukan reload halaman, server mengirimkan ulang urutan event durable turn dari log/penyimpanan event (bukan snapshot `TurnView` hasil fold Rust).

### 2. Peran klien web (satu-satunya mesin fold)
- `web/src/lib/turnParts` (`applyEnvelope` dan `foldTurn`) tetap menjadi satu-satunya fungsi fold untuk live stream, resume, dan riwayat `/messages`.
- Respons `/messages` mengirimkan daftar event durable per turn (atau referensi aliran event yang langsung dilipat oleh `foldTurn` di `web/src/store`), sehingga live render dan reload render dijamin melewati satu fungsi fold TypeScript yang sama.

### 3. Kode yang dihapus di server
- Hapus fungsi `apply`, `fold`, `compact`, `TurnView`, dan helper proyeksi teks (`speech_text`) dari `web::turn_fold`; pertahankan hanya tipe wire envelope/event yang diperlukan untuk serialisasi SSE.
- Hapus jalur penyimpanan dan penggabungan trace terlipat (`web_turn_traces.json`, `to_trace`, `merge_traces_into_messages`) dari `web::turn_registry` dan `web::routes`.

### 4. Pengujian acuan yang perlu diperbarui
- Rust `web`: pengujian unit `web::turn_registry`, `web::routes`, dan `web_tests` (verifikasi streaming envelope, delta share final id, dan replay `?after=`).
- Web TS: `web/src/lib/turnParts.test.ts`, `web/src/kit/ordered-turn.test.tsx`.
