# Design: Arsitektur Target MonoHarness

Dokumen ini memadatkan peta penyederhanaan MonoHarness yang disetujui pemilik. Fokusnya adalah mempertahankan mekanisme inti yang sudah matang dan menghapus jalur duplikat tanpa menulis ulang sistem dari nol.

## Komponen Inti

| Komponen | Tugas |
| --- | --- |
| Event Log | Log append-only `stream, seq, kind, time, audience, data`. Stream = head atau satu thread. Konteks, UI, biaya, audit, dan pemulihan membaca dari sini. |
| Runner | Satu giliran per stream. Event yang masuk di tengah giliran dibaca pada langkah berikutnya (mailbox = log + cursor). Bangun yang menumpuk digabung. |
| Gate | Aturan kode murni sebelum panggilan model: ditujukan ke bot (DM, mention, reply)? cocok dengan Commitment aktif? duplikat? jam tenang? kuota proaktif? Input yang ditolak tetap dicatat dengan alasan tanpa biaya model. Hanya di head. |
| Commitment | Satu buku tunggu untuk jadwal, pemicu event (+ kondisi), janji, kartu persetujuan, pertanyaan ke pengguna, thread yang menunggu, dan tidur. Dibangun dari `ExpectationBook` di `monoharness-core`. |
| AgentLoop | `Context -> Reasoning -> Guardrails -> Tools -> State -> Loop Control -> Reasoning`. Head dan hands memakai mesin yang sama dengan `AgentProfile` berbeda. |
| Guardrails | Aturan `allow` / `ask` / `deny` per tool dan tingkat risiko, ditambah karantina tiga pintu untuk input tidak tepercaya (web, berkas, pihak lain). `ask` memunculkan kartu persetujuan. Thread mendapat subset izin head. |
| Plugin | Paket fleksibel dengan manifest: UI aplikasi (menu, tombol, halaman pengaturan, pairing), hook pada titik terdefinisi (berbatas waktu, tetap lewat Guardrails), sumber event, tool, konfigurasi, cakupan per soul atau global, izin dan risiko terdeklarasi. Proses terpisah terawasi (Waist-2). |
| MCP | Klien MCP standar untuk tool dan resource server MCP. UI inline mengikuti MCP Apps bila server mendukungnya. Terpisah dari plugin. |
| Soul | Namespace: log, memori, playbook, dan plugin dipartisi per soul. Head dan hands berbagi Identity dan Memory. |
| Audience | Setiap event membawa audiens. Konteks, Memory, Learning, dan `speak` hanya memakai data yang boleh dilihat audiens saat ini. |

## Dipertahankan dari Harness Saat Ini

- Algoritma memori dan pembelajaran: segmentasi episode (`Open -> Provisional -> Sealed`), gist, fade (gaya ACT-R), credence Beta, SkillBook (pelajaran kontrastif, siklus prosedur `trial -> active -> retired`), isolasi audiens / `VisibleScope`, determinisme dan replay.
- Lapisan model: `models.toml` / registry, discovery, effort per keluarga model, fallback, circuit breaker, pencatatan usage dan biaya.
- Embedder lokal `EmbeddingGemma 2` (sidecar) + pencarian hibrida FTS5 dan vektor.
- Pola kartu persetujuan (approval cards), multi-soul, dan proses plugin terisolasi lewat Waist-2.
- Pemicu tidur saat idle (`sleep_idle_ms` 300000, `sleep_min_episodes` 4) dengan lanjut tanpa duplikasi.

## Dihapus

- Jalur tunggu duplikat di luar `monoharness-core`: store cron concierge terpisah, peta persetujuan ganda antara `monoharness-valve` / `monoharness-gateway` / `monoharness-web`, delegasi pemilik dan rute pertanyaan/janji terpisah.
- Pelipatan giliran sisi server (`turn_fold`, `turn_registry` di `monoharness-web`); server hanya mengalirkan event dan klien yang melipat.
- Backend embedder `none` dan `scripted` (tersisa `EmbeddingGemma 2` sidecar, OpenAI-compatible, dan `hash` untuk tes).
- Backend indeks vektor `hnsw_rs` dan `usearch` (tersisa satu backend flat brute-force).
- Codec biner manual untuk event dan snapshot (`monoharness-core`), diganti codec berbasis `serde`.
- Solver SMT Cedar (`cedar-policy-symcc` / cvc5) dan tingkat taint ketiga (`Provisional`), disederhanakan menjadi tabel `allow`/`ask`/`deny` dengan dua tingkat kepercayaan (`Untrusted`, `Trusted`) sambil mempertahankan perilaku karantina tiga pintu.
- `monoharness-lab` keluar dari anggota workspace Cargo utama ke workspace mandiri.

## Privasi Grup dan Audiens

- Setiap event mencatat tempat (DM, grup) dan audiensnya.
- Perakitan konteks kerja dan pencarian memori hanya memakai event/memori yang terlihat oleh audiens saat ini. Informasi dari DM tidak pernah muncul di grup.
- Episode dan gist terkunci per audiens; konsolidasi tidur tidak pernah menggabungkan lintas audiens.
- `speak` hanya mengirim ke audiens percakapan saat ini; mengutip tempat lain ditolak kecuali diizinkan pemilik.
- Hard forget menghapus event, vektornya, dan seluruh ringkasan turunannya.

## Memori dan Embedder

- **Waktu pencarian**: di awal giliran head (pesan masuk), di awal tugas thread (brief), dan pada setiap pesan baru ke thread. Tidak dijalankan di setiap langkah tool.
- **Kueri**: pesan terbaru atau brief + judul tugas; filter audiens diterapkan sebelum pemeringkatan.
- **Injeksi**: hasil di atas ambang relevansi ditambahkan sebagai pesan baru di akhir konteks kerja lengkap dengan ID. Item yang sudah ada di konteks tidak diinjeksi ulang. Jumlah maksimum menyesuaikan jendela konteks model. Prefiks prompt stabil tidak pernah ditulis ulang agar cache prompt tetap mengenai sasaran.
- **Penulisan**: hanya oleh Learning. Permintaan eksplisit "ingat ini" dicatat ke log dan diproses oleh Learning. Pengguna dapat melihat, mengoreksi, dan menghapus seluruh memori.
- **Embedder**: `EmbeddingGemma 2` (sidecar lokal), endpoint OpenAI-compatible, `hash` (khusus tes).
- **Indeks vektor**: satu backend flat (brute-force).

## Konteks Kerja, Report, dan Fallback

Satu tugas = satu konteks kerja:
1. Bagian stabil: definisi tool, Identity, aturan profil.
2. Awal tugas: brief dari koordinator (thread) atau percakapan (head).
3. Bagian bertumbuh: balasan model, panggilan tool, hasil tool, pesan baru, memori terinjeksi.

Aturan ketat:
- Pesan lama tidak pernah dimodifikasi (menjaga cache prompt).
- Keluaran tool besar dipangkas saat masuk (kepala + ekor + penunjuk ke isi penuh di log).
- Kompakasi hanya dilakukan mendekati batas konteks: bagian lama menjadi satu ringkasan, lalu penambahan berlanjut.
- Setiap tugas wajib ditutup dengan **Report** terstruktur (hasil, artefak, keputusan, sisa pekerjaan/risiko, pelajaran, referensi event-id) yang ditulis di konteks yang sama (memanfaatkan cache, tanpa panggilan ringkasan tambahan).
- Jika Report tidak dapat ditulis (konteks penuh, anggaran habis, crash), sistem menyusun **fallback Report** deterministik dari log tanpa panggilan model (status `incomplete`, panggilan tool terakhir, artefak).
- Koordinator hanya menerima Report, tidak pernah transkrip penuh; detail ditarik dari log lewat event-id.

## Thread Paralel dan Preview Tanpa Spam

- **Thread paralel (v0.1)**: maksimal 3 thread aktif per soul; sisanya antre. Tool mendeklarasikan resource yang ditulis (misalnya folder workspace); eksekutor menserialkan penulisan ke resource yang sama sementara pembacaan tetap paralel.
- **Preview**: server mengalirkan delta dengan ID yang sama dengan event akhir; pelipatan hanya terjadi di klien. Setiap adapter mendeklarasikan kapabilitas preview (`native draft`, `message edit`, `none`) dan interval edit minimum. Delta digabung dan pesan yang sama diedit dengan throttling tanpa memicu notifikasi; hanya pesan akhir yang dikirim sebagai pesan. Platform tanpa edit menampilkan indikator mengetik lalu pesan akhir.

## Pembelajaran dan Jadwal Tidur

Yang membaik adalah konteks (memori, playbook heuristik, skill), bukan bobot model:
1. Refleksi akhir tugas: field `lessons` dari Report menjadi kandidat heuristik beserta sumbernya.
2. Tidur / konsolidasi: thread berprofil `learning` pada model termurah yang aktif melakukan deduplikasi, penggabungan, penilaian credence, penandaan konflik, pelemahan item usang/gagal (fade), dan peringkasan episode lama (gist) tanpa melintasi audiens.
3. Uji coba (`trial`): heuristik dan prosedur baru mulai sebagai `trial`; credence bergerak mengikuti hasil tugas nyata; yang membantu menjadi `active`, yang merugikan menjadi `retired`. Semua perubahan berversi dan dapat di-rollback. Identity dan Guardrails tidak pernah berubah otomatis tanpa izin pemilik.

Jadwal tidur otomatis (tanpa pengaturan rumit):
- Pemicu utama (idle): tidak ada percakapan selama beberapa menit dan cukup episode baru (bawaan: 5 menit idle, minimal 4 episode).
- Fallback malam: soul yang terus sibuk dan belum tidur selama 24 jam akan tidur pada pukul 03:00 waktu lokal soul jika ada episode baru.
- Tidak mengganggu: berjalan per episode; saat pengguna tiba, berhenti di batas episode dan lanjut kemudian tanpa duplikasi.
- Hemat: tidak ada episode baru berarti tidak jalan; memakai model aktif termurah; batas biaya harian otomatis; sisa menunggu siklus berikutnya.
- Transparan: setiap siklus tidur dicatat di log aktivitas; tersedia satu sakelar untuk mematikannya.

## Gerbang Evaluasi dan Pertumbuhan Log

Gerbang evaluasi dijalankan di setiap PR Tahap 1 di samping `ci-local.sh --full` dan E2E paritas produksi:

| Gerbang | Ukuran | Syarat Lulus |
| --- | --- | --- |
| Privasi | Skenario DM/grup lintas audiens | 0 kebocoran |
| Recall | Dataset tetap (subset di fixture conformance) | `hit@k` tidak turun dari baseline |
| Speak atau diam | Fixture pesan grup dan DM | Akurasi tidak turun dari baseline |
| Biaya | Tugas standar: token, cache hit, panggilan model | Tidak lebih buruk > 5% dari baseline |
| Ukuran | Baris kode produksi per crate | Hanya boleh turun |

Pertumbuhan log dan observabilitas:
- Event kecil disimpan permanen (kecuali dihapus pengguna). Payload besar (keluaran tool, lampiran) disimpan terpisah dan dihapus otomatis setelah 90 hari; event menyimpan ringkasan dan penunjuk.
- Tabel turunan (memori, Commitment, indeks) dapat dibangun ulang dari log; snapshot berkala dipakai untuk start cepat.
- Setiap giliran mencatat usage (token, cache hit, biaya); setiap keputusan Gate mencatat alasannya.

## Cakupan v0.1 dan Aturan Keputusan Bahasa

Cakupan v0.1:
- Pembelajaran lapis 1–3 memakai mekanisme yang ada; tanpa replay berbasis juri model.
- Maksimal 3 thread aktif per soul.
- Gate tidak mendeteksi sapaan implisit di grup; di grup bot menjawab saat di-mention, di-reply, atau cocok dengan Commitment.
- Tahap 2 tidak wajib untuk v0.1.

Keputusan bahasa:
- Saat ini dan sepanjang Tahap 1: runtime Rust, WebUI TypeScript, sidecar embedding terpisah.
- Spike (gerbang Tahap 2): tulis ulang CLI (~6k LOC) dalam Go yang berbicara ke API HTTP gateway yang ada; ukur token, biaya, waktu agen, dan jumlah bug dibanding Rust pada perubahan setara.
- Aturan keputusan: jika Go jelas lebih murah (`>= 30%` lebih hemat token atau waktu agen tanpa kenaikan bug), seluruh runtime pindah ke Go bertahap setelah v0.1 dan Rust dihapus; jika tidak, tetap Rust. Tidak ada arsitektur permanen campuran Go + Rust. Plugin baru boleh ditulis dalam Go hari ini lewat Waist-2.

## Urutan Migrasi dan Anggaran Baris

Urutan Tahap 1 (penyederhanaan di Rust):
1. `eval-gates-and-line-budget`
2. `prune-workspace`
3. `commitment-single-book`
4. `memory-auto-injection`
5. `client-only-turn-fold`
6. `task-report`
7. `sleep-schedule`
8. `plugin-mcp-separation`
9. `serde-state-codecs`
10. `guardrails-two-trust-levels`

Anggaran baris kode produksi (tanpa tes):

| Komponen | Saat Ini | Target Akhir Tahap 1 | Jika Tahap 2 Selesai |
| --- | --- | --- | --- |
| Produk Rust | ~131k | ~100k | 0 |
| Lab | ~39k di workspace | Di luar workspace | Di luar workspace |
| Go | — | — | ~40–50k |
| TypeScript web | ~25k | ~20k | ~20k |
| Total produk | ~156k | ~120k | ~60–70k |
