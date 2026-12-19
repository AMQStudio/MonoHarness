# Riset: membuat MonoHarness proaktif

Dec 18, 2026 · @Muqsith

MonoHarness sudah punya hampir semua primitif agent proaktif: janji berjadwal cron, gate deterministik, jam tenang, batas pesan harian, dan digest. Yang belum ada adalah “mata” ke dunia luar dan rutinitas yang hemat: plugin sensor yang memantau sumber (RSS, GitHub, email, kalender) tanpa LLM, lalu rutinitas terjadwal yang membangunkan model hanya saat ada yang berubah. Rekomendasiku: bangun itu sebagai plugin plus perluasan kecil pada expectation, tanpa primitif core baru. Pola terbaik untuk ditiru datang dari cron Hermes Agent dan automation job OpenClaw, sebagai konsep, bukan kode.

Penanda: **\[Fakta\]** sudah kuverifikasi di sumbernya, **\[Hipotesis\]** dugaanku yang perlu diuji di Lab, **\[Estimasi\]** hitungan kasar.

## Kondisi MonoHarness sekarang

Dibaca dari repo publik AMQStudio/monoharness, commit 6f8410b tanggal 16 Desember 2026. **\[Fakta\]**

| Komponen | Status | Lokasi |
| --- | --- | --- |
| Gate bangun atau diam | Ada. Versi V2: Go hanya jika ada komitmen (disapa langsung, janji jatuh tempo, rantai kerja berlanjut); selain itu Silent | crates/core/src/gate/decide.rs |
| Janji berjadwal | Ada. Cron 5 field dengan zona waktu dan recurrence | crates/core/src/expectations |
| Jam tenang, batas harian, digest | Ada. Jam tenang 22.00 sampai 07.00, maksimal 8 pesan proaktif per hari, digest jam 08, 13, 19, tembus darurat di urgensi 0,90 | crates/valve/src/quiet\_hours.rs |
| Anggaran harian dan ledger | Ada | crates/core/src/ledger |
| Konsolidasi saat idle (sleep) | Ada, idle default 300 detik | crates/core/src/config.rs |
| Plugin body | Katalog resmi hanya Telegram dan WhatsApp; MCP Bridge tersedia sebagai preset untuk tools | official-catalog.json, plugin\_presets.rs |
| Sensor sumber luar (email, kalender, RSS, GitHub) | Belum ada | - |
| Papan tugas untuk pemilik | Belum ada sebagai tampilan khusus | - |

Skor proaktif di README repo: ProactiveBench 0,638 (n=47), PM-Bench 0,438 (n=16), When2Speak 0,260 (n=100).

**\[Hipotesis\]** Kelemahan utamanya bukan di gate. Pertama, tanpa sensor, soul hanya bisa proaktif dari janji yang dibuat lewat chat. Kedua, PM-Bench yang rendah menandakan janji dari ucapan seperti “ingatkan aku besok” belum selalu tertangkap menjadi expectation. Skor When2Speak 0,26 jauh di bawah strategi selalu diam (test set When2Speak sekitar 87% SILENT), jadi kemungkinan harness benchmark menandai tiap giliran sebagai disapa sehingga keputusan jatuh ke model. Ini perlu dicek di Lab sebelum diperbaiki.

## Pola arsitektur agent proaktif

Agent proaktif adalah agent reaktif ditambah tiga hal: sesuatu yang membangunkannya tanpa disapa, cara memutuskan apakah layak bicara, dan state yang bertahan antar bangun.

1. **Pemicu:** jadwal (cron), event masuk (webhook, pesan), dan polling sumber (watch). Polling dan webhook menghasilkan event ke antrean yang sama, tidak memanggil model langsung.
2. **Pra-saring tanpa model:** cek deterministik dulu. Ada data baru? Sudah pernah dilaporkan (hash)? Sedang jam tenang? Anggaran habis? Hermes menjalankan preflight sebelum LLM; OpenClaw punya skipIfScratchEmpty dan idleOnly.
3. **Penilaian kapan bicara:** Horvitz (1999) merumuskannya sebagai bertindak hanya jika manfaat yang diharapkan melebihi biaya gangguan. Praktisnya, naikkan hanya hal yang mengubah langkah pengguna berikutnya, masih sempat ditindaklanjuti, dan belum ia ketahui. When2Speak menunjukkan model zero-shot cenderung terlalu sering bicara, jadi ambangnya perlu dikalibrasi.
4. **Diam sebagai keluaran resmi:** token khusus untuk “tidak ada yang perlu dikirim” (Hermes memakai \[SILENT\], OpenClaw memakai NO\_REPLY), dan keputusan diam itu dicatat. MonoHarness sudah mencatat keputusan diam.
5. **Batching:** hal tidak mendesak dikumpulkan ke ringkasan (digest atau morning brief); hanya hal mendesak yang menembus.
6. **Memori dan state:** apa yang sudah dilaporkan, apa yang masih terbuka, dan janji ke pengguna. Tanpa ini agent mengulang berita lama.
7. **Tiga pola keterlibatan manusia:** notify, question, review (LangChain, ambient agents). Papan tugas atau inbox menampilkan ketiganya di satu tempat.
8. **Biaya:** model murah dipatok per rutinitas, batas panggilan per hari, dan retry yang tidak memakan token.
9. **Keamanan:** aksi keluar butuh persetujuan, rutinitas tidak boleh membuat rutinitas baru (aturan Hermes), dan konten dari sumber luar diperlakukan sebagai tercemar (taint).

Fitur Claude Duet yang terlihat dari luar (morning brief, check-in berkala di jam aktif, scheduled task, papan Tasks, memori, draf yang menunggu persetujuan) semuanya bisa dipetakan ke pola di atas.

## Paper yang relevan

| Paper | Inti | Relevansi |
| --- | --- | --- |
| Horvitz, Principles of Mixed-Initiative User Interfaces (CHI 1999) | Bertindak berdasarkan utilitas harapan dibanding biaya gangguan | Dasar teori gate; sudah dirujuk di RESEARCH.md |
| Proactive Agent: Shifting LLM Agents from Reactive Responses to Active Assistance (thunlp, ICLR 2025, arXiv 2410.12361) | ProactiveBench 6.790 event; reward model dari label terima atau tolak manusia; model yang di-fine-tune mencapai F1 66,47% | Ide hakim murah untuk menilai usulan proaktif; datanya sudah dipakai di Lab |
| Liu dkk., Proactive Conversational Agents with Inner Thoughts (CHI 2025, arXiv 2501.00383) | Agent menyimpan pikiran terselubung dan motivasi intrinsik, lalu bicara saat motivasinya melewati ambang | Sudah dirujuk di RESEARCH.md; cocok untuk inisiatif tanpa disapa di tahap akhir |
| Nama dkk., When2Speak (Duke, arXiv 2605.05626) | 216.799 contoh; zero-shot terlalu sering bicara (GPT-4o-mini macro F1 0,569); SFT 8B mencapai 0,740 tapi melewatkan sekitar separuh intervensi yang perlu; RL dengan reward asimetris menaikkan recall bicara ke sekitar 0,8 | Ambang perlu dituning di data validasi; classifier kecil bisa jadi neural controller opsional |
| Sleep-time Compute (Letta, arXiv 2504.13171) | Memproses konteks saat idle supaya jawaban nanti lebih murah dan cepat | MonoHarness sudah punya sleep; bisa dipakai untuk menyiapkan bahan brief sebelum jadwalnya |

RESEARCH.md juga merujuk PM-Bench (2607.12385) dan ProACT (2607.03730); keduanya belum kuverifikasi sendiri.

## Repo open-source yang relevan

Metadata dicek lewat GitHub pada 18 Desember 2026. **\[Fakta\]**

| Repo | Isi yang relevan | Bahasa, lisensi | Status | Yang bisa diambil |
| --- | --- | --- | --- | --- |
| NousResearch/hermes-agent | Cron: tick 60 detik, jobs.json, file lock, sesi baru per job, \[SILENT\], kegagalan selalu dikirim, cron tidak boleh membuat cron, preflight tanpa LLM (blocked\_config), job skrip tanpa LLM, model dipatok per job | Python; GitHub tidak membaca lisensinya otomatis, Nous menyebut MIT | Sangat aktif, sekitar 274 ribu bintang | Konsep: hampir semua guardrail cron-nya |
| openclaw/openclaw | Heartbeat lama (HEARTBEAT.md tiap 30 menit) sudah dipensiunkan, diganti automation job biasa: job Proactive check nonaktif secara default, activeHours, idleOnly, skipIfScratchEmpty, NO\_REPLY, pengiriman hanya ke pemilik | TypeScript, MIT | Sangat aktif, sekitar 396 ribu bintang | Konsep, plus pelajaran bahwa heartbeat polos akhirnya diganti job terjadwal biasa |
| CopilotKit/OpenDuet | Template agent proaktif: morning brief, triage Gmail, Calendar, Slack dengan alasan satu baris, routines, saran tugas, approval Allow once, Always allow, Refuse, audit log | TypeScript (Bun), MIT | Tahap awal, push terakhir 9 Desember 2026, sekitar 2,3 ribu bintang | Konsep produk dan UX papan tugas |
| agno-agi/agno | Platform agent dengan jadwal, durable execution, persetujuan manusia, memori | Python, Apache-2.0 | Aktif, sekitar 43,5 ribu bintang | Konsep durable execution |
| langchain-ai/agent-inbox | UI inbox untuk notify, question, review | TypeScript, MIT | Diarsipkan | Konsep tiga status papan tugas |
| letta-ai/letta | Agent stateful; sleep-time agent berjalan tiap N langkah (default 5) dan memperbarui memory block | Apache-2.0 | Push terakhir 18 Oktober 2026, sekitar 25,8 ribu bintang | Konsep; MonoHarness sudah punya padanannya |
| lsdefine/GenericAgent | Agent self-evolving sekitar 3 ribu baris, memori 5 lapis, scheduler cron, goal mode berbatas waktu, conductor untuk sub-agent | Python, MIT | Aktif, sekitar 14,6 ribu bintang | Konsep goal mode; lebih relevan untuk Sanka |
| thunlp/ProactiveAgent | Kode dan data ProactiveBench plus reward model | Python, Apache-2.0 | Push terakhir Mei 2026 | Data Lab dan reward model sebagai hakim |
| apalis-dev/apalis | Job runner Rust: apalis-cron, storage SQLite dan Postgres, retry, timeout, rate limit, workflow, middleware tower; versi 1.0 | Rust, MIT | Aktif, sekitar 1,5 ribu bintang | Kode, tapi hanya di plugin sensor atau MonoSaaS, bukan di core |
| mvniekerk/tokio-cron-scheduler | Cron di atas Tokio | Rust, Apache-2.0 | Push terakhir Oktober 2025 | Tidak perlu, core sudah punya parser cron |

Repo memori seperti mem0 dan graphiti tidak kumasukkan karena MonoHarness sudah punya memori sendiri dan README-nya sudah membandingkan keduanya.

Tidak ada satu repo pun yang layak diambil kodenya ke core: semuanya berbahasa lain atau melanggar invariant satu antrean dan satu konsumen. Nilainya ada di pola dan guardrail.

## Rekomendasi: modul proaktif minimal

Prinsipnya tidak menambah primitif core, sesuai complexity budget di ARCHITECTURE.md. Semua dibangun dari expectation yang sudah ada, plugin Waist-2, dan valve.

1. **Plugin body-watch (sensor):** program terpisah lewat Waist-2. Tiap sumber punya interval polling dengan jitter, menormalkan item, menghitung hash blake3, dan hanya mengirim percept untuk item baru atau berubah. Audience hanya pemilik, konten ditandai taint, nol panggilan LLM. Plugin tidak menilai penting atau tidak (invariant adapter never thinks); dedup hash termasuk penginderaan. Sumber pertama RSS atau Atom dan GitHub karena tanpa OAuth, lalu IMAP dan CalDAV.
2. **Rutinitas sebagai expectation berulang:** cron plus purpose, scope (kanal sensor mana yang dibaca), dan model murah yang dipatok. Saat jatuh tempo, komitmen memicu Go, model membaca percept baru dalam scope sejak run terakhir, lalu mengirim pesan atau diam.
3. **Lewati jika kosong:** jika tidak ada percept baru dalam scope, rutinitas selesai tanpa memanggil model dan dicatat sebagai diam dengan alasan baru, misalnya EmptyRoutine. Ini perluasan aditif pada expectation dan DecisionReason. **\[Hipotesis\]** perlu dipastikan apakah ini masih dianggap bukan primitif baru.
4. **Watch mendesak:** expectation terbuka yang cocok dengan kanal sensor dan predikat terstruktur (misalnya status PR berubah jadi merged), bukan daftar kata. Percept yang cocok langsung Go, tetap lewat jam tenang dan batas harian di valve.
5. **Diam dan gagal:** model menutup dengan resolve tanpa act berarti diam. Kegagalan (provider mati, sumber error) selalu dilaporkan ke pemilik, mengikuti Hermes.
6. **Guardrail di valve:** rantai yang dipicu rutinitas tidak boleh membuat expectation berulang baru kecuali oleh pemilik; aksi yang berasal dari konten sensor butuh approval; preflight (kunci provider, tempat tujuan) dijalankan sebelum model dan kegagalannya menghasilkan receipt held; anggaran dihitung per rutinitas.
7. **Papan tugas:** proyeksi read-only dari expectation terbuka, receipt held, dan antrean digest di WebUI dan TUI, dengan tiga status notify, question, review.

### Urutan pengerjaan

1. Tulis skenario Lab dulu, karena perubahan core butuh bukti Lab: rutinitas dengan dan tanpa item baru, morning brief, watch PR, jam tenang. Ukur jumlah panggilan model, diam yang benar, dan ketepatan waktu.
2. Implementasikan lewati jika kosong serta konvensi diam dan gagal (poin 3 dan 5).
3. Buat plugin body-watch dengan sumber RSS dan GitHub.
4. Tambah perintah concierge untuk membuat, melihat, dan membatalkan rutinitas dan watch dari chat, memakai validate\_cron\_expr yang sudah ada.
5. Pasang guardrail valve (poin 6).
6. Bangun papan tugas di WebUI dan TUI.
7. Belakangan: classifier kecil untuk inisiatif tanpa disapa (data When2Speak), ambangnya dituning di data validasi, dipasang sebagai neural controller opsional.

## Trade-off biaya

| Pola | Panggilan model per hari | Catatan |
| --- | --- | --- |
| Heartbeat polos tiap 30 menit (pola lama OpenClaw) | 48 | Tetap jalan walau tidak ada apa-apa |
| Cron LLM 4 kali sehari (pola Hermes) | 4 | Tetap memanggil model walau kosong, kecuali job skrip |
| Usulan: sensor tanpa LLM dan rutinitas lewati jika kosong | 0 sampai 4, ditambah watch mendesak | Model hanya dipanggil saat ada perubahan |

**\[Estimasi\]** Satu run rutinitas sekitar 5.000 sampai 10.000 token masukan dan di bawah 1.000 token keluaran. Empat run sehari berarti sekitar 25.000 sampai 45.000 token per hari, atau 0,8 sampai 1,4 juta token per bulan per soul, dan lebih kecil lagi pada hari sepi. Kalikan dengan harga model murah pilihanmu; harganya cek langsung di provider. Polling sensor hampir tidak memakan CPU dan RAM, jadi muat di server 4 vCPU dan 8 GB.

- **Polling atau webhook:** polling sederhana dan tidak butuh endpoint publik, tapi terlambat sampai satu interval dan terbatas rate limit API. Webhook lebih cepat dan murah, tapi butuh endpoint publik, jadi lebih cocok untuk MonoSaaS.
- **Batching atau ketepatan waktu:** digest menghemat perhatian, tapi hal mendesak harus lewat watch eksplisit.
- **Lewati jika kosong:** hemat token, tapi rutinitas yang memang harus jalan walau tanpa data baru (misalnya pengingat murni) perlu bisa mematikan prasyarat ini.

## Sumber

- Repo AMQStudio/monoharness: ARCHITECTURE.md, README.md, RESEARCH.md, docs/mechanisms-and-cases.md, kode di crates/core, crates/valve, crates/gateway (commit 6f8410b)
- Dokumentasi OpenClaw, halaman Heartbeat (gateway)
- Dokumentasi Hermes Agent, halaman Cron (user guide)
- Dokumentasi Letta, halaman sleep-time agents
- LangChain, artikel Introducing ambient agents
- README GitHub: CopilotKit/OpenDuet, lsdefine/GenericAgent, agno-agi/agno, apalis-dev/apalis
- arXiv 2410.12361, 2501.00383, 2605.05626, 2504.13171
- Metadata repo (bahasa, lisensi, bintang, tanggal push) dari pencarian GitHub, 18 Desember 2026
