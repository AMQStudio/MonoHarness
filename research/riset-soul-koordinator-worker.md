# Riset: Soul koordinator dan worker subagent untuk MonoHarness

Tanggal: 19 Desember 2026. Riset saja, repo tidak diubah.

## Ringkasan

Perlakukan worker sebagai alat yang dipanggil soul dengan konteks segar, bukan handoff. Untuk kode Rust, acuan terbaik adalah multi-agent v2 di Codex, yang lisensinya Apache-2.0 seperti MonoHarness.

### Pembagian acuan: Claude Code vs Codex

- **Konsep dari Claude Code:** worker dengan konteks segar, hanya ringkasan yang kembali ke induk, dan batas langkah yang menghasilkan hasil parsial. Claude Code bukan open source, jadi yang dipakai hanya dokumentasinya.
- **Kode dari Codex CLI:** repo openai/codex berlisensi Apache-2.0, intinya di `codex-rs` (Rust). Mekanisme mailbox, `wait`, `agent_max_depth` dan `max_concurrent_threads_per_session` bisa dibaca dan diadaptasi langsung.
- **Yang tidak diambil dari Codex:** default-nya mem-fork seluruh histori ke worker (`fork_turns: all`). Untuk MonoHarness, pakai mode `fork_turns: none` supaya sesuai dengan pola konteks segar ala Claude Code.

## Kondisi MonoHarness (repo publik, commit 6f8410b, 16 Des)

- Soul tidak menyimpan riwayat chat yang terus memanjang. Di setiap wake, konteks dirakit ulang dari `ContextSections`, yaitu prefix stabil yang bisa di-cache (anchor, principles, static caps, self guide) ditambah bagian dinamis (working memory, recall, place tail, trigger).
- `WorkingMemoryState` sudah terstruktur: goal, constraints, plan_steps, touched_artifacts, verification, decisions, audience dan taint.
- Valve sudah punya `ChainBrake` (`max_chain_wakes` 8), `BudgetExhausted` dan `PendingApproval`. Spec `multi-agent-coordination` juga sudah mengatur rantai delegasi dengan `hop_count`.
- `turn.metrics` dan `experiment-driven-harness` tidak ada di repo publik, jadi keduanya belum diperiksa.

## Perbandingan (fakta dari dokumentasi atau kode)

| Sistem | Konteks yang dibawa worker | Yang kembali ke induk | Batas |
|---|---|---|---|
| Claude Code subagent | prompt sendiri + pesan tugas, tanpa histori induk (kecuali mode fork) | ringkasan saja | nesting 3 lapis, ≥20 paralel, maxTurns menghasilkan hasil parsial yang bisa dilanjutkan |
| Hermes `delegate_task` | percakapan baru berisi context + goal (+ output_schema) | ringkasan, maks 24.000 karakter | kedalaman 1, 10 paralel, anak tidak boleh clarify, memory atau send_message |
| OpenCode | sesi anak dengan konteks segar, selalu di background | laporan saat anak idle | `steps`: di langkah terakhir tool dicabut dan worker wajib meringkas |
| Codex (Rust) | default fork histori penuh (`fork_turns: all`), atau `none` | FINAL_ANSWER lewat mailbox dan `wait` | `agent_max_depth`, `max_concurrent_threads_per_session` |
| Letta | default fork; `fork_context: false` berarti hanya prompt | pesan terakhir | tidak disebut |
| OpenHands SDK | percakapan baru (TaskToolSet) | status + teks | sinkron, bisa dilanjutkan lewat task_id |
| LangChain subagents | satu pesan berisi query | pesan terakhir | tidak disebut |
| OpenAI Agents SDK handoff | seluruh histori pindah ke agent baru | agent baru yang menjawab | input_filter opsional |
| Magentic (MS Agent Framework) | konteks bersama yang dipegang manajer | progress ledger tiap ronde | stall count memicu replan |

Status dan lisensi:
- Semua masih aktif, kecuali repo AutoGen yang sudah diarsipkan. Paket langgraph-supervisor juga sudah tidak dipelihara.
- MIT: OpenAI Agents SDK, LangGraph, OpenHands SDK, OpenCode, MS Agent Framework. Apache-2.0: Codex, Letta.
- Claude Code bukan open source; hanya dokumentasinya yang dipakai.
- Lisensi Hermes tertulis NOASSERTION di GitHub, perlu dicek manual.

## Rekomendasi untuk MonoHarness

1. **Delegasi sebagai aksi soul:** soul tetap satu-satunya yang bicara ke orang. Hasil worker masuk antrean sebagai event, sama seperti hasil model sekarang.
2. **Brief dari WorkingMemory:** objective, constraints, plan step yang relevan, artifact, format output, tool yang boleh dipakai dan budget.
3. **Konteks segar:** worker tidak membawa recall, place_tail atau memori orang. Yang diwarisi hanya prefix stabil, supaya cache bisa dipakai lagi tanpa membocorkan data pribadi. Fork penuh ala Codex atau Letta tidak disarankan karena alasan privasi itu.
4. **Hasil balik:** ringkasan dengan batas panjang, ditambah `WorkingMemoryUpdate` yang diterapkan soul lewat `apply_update`. Hasil besar ditulis ke workspace, worker cukup mengirim referensinya.
5. **Rem deterministik di valve:**
   - Kedalaman 1: worker tidak boleh mendelegasikan lagi.
   - Mulai dengan 1–2 worker paralel.
   - Batas langkah per worker memakai hitungan chain wake, dan worker punya budget token sendiri.
   - Stall: worker berhenti dengan hasil parsial kalau N langkah berturut-turut tidak mengubah artifact atau verification.
   - Aksi worker yang butuh izin naik ke soul sebagai `PendingApproval`.
6. **Saat proaktif:** keputusan soul memulai worker tanpa diminta tetap lewat `proactive_cap` dan `budget_guard`.

Yang tidak disarankan:
- Handoff ala OpenAI, karena soul tidak lagi memegang percakapan.
- Konteks bersama ala Magentic, karena boros token.
- Progress ledger yang dinilai LLM, karena melanggar invariant bahwa valve memutuskan dari fakta.
- Nesting berlapis. Hermes sendiri mencontohkan kedalaman 3 × 3 anak bisa jadi 27 worker sekaligus.

## Eksperimen (berpasangan, ≥3 seed, T1–T3)

- **A:** turn langsung seperti sekarang.
- **B:** soul + worker dengan model yang sama.
- **C:** seperti B, tapi worker memakai model murah.
- **H1:** untuk tugas panjang, B tidak kalah akurat dari A dan konteks soul saat memutuskan lebih kecil.
- **H2:** untuk tugas pendek, A menang di biaya dan latensi. Kalau benar, delegasi perlu gerbang ambang plan_steps.
- **H3:** C lebih murah dari B tanpa penurunan akurasi yang melewati batas yang ditetapkan.
- **Metrik:** keberhasilan tugas, token input/cache read/cache write/output, jumlah panggilan model, biaya, latensi p50/p95, ukuran konteks soul, dan kegagalan worker karena constraint tidak ikut di brief.

## Risiko biaya

- Anthropic melaporkan agent memakai sekitar 4× token chat, dan sistem riset multi-agent mereka sekitar 15×.
- Cache berlaku per model. Worker dengan model lain tidak bisa memakai cache soul, jadi H3 dan penghematan cache saling bertolak.
- Definisi tool ada di awal prefix, jadi mengubahnya membuang seluruh cache. Saran: soul dan worker memakai static caps yang sama, pembatasan tool dilakukan di action door valve. Akibatnya worker bisa mencoba tool terlarang dan membuang langkah; ini ikut diukur.
- Cache Anthropic default berumur 5 menit (tulis 1,25×, baca 0,1×, atau 0,05× untuk Opus/Sonnet 5.5). Worker yang jalan lebih lama membuat cache soul kedaluwarsa. Opsi 1 jam biaya tulisnya 2×.
- Formula di `lab/src/baseline.rs` memberi bobot 0,25 untuk cache read, padahal tarif aslinya 0,1× atau 0,05×. Kalau formula itu dipakai, untung cache terlihat lebih kecil dari kenyataan.

Belum dicek: nilai default kedalaman dan jumlah paralel di Codex (baru nama config-nya).

## Pola task persisten dan hybrid

Bagian ini ditambahkan 19 Desember 2026. Isinya hanya memakai sumber publik tentang Claude Duet. Cara kerja internalnya tidak dipublikasikan, jadi tidak dibahas.

### Fakta dari sumber publik (Claude Duet)

- **Satu thread utama:** Claude mengirim pesan "in one continuous thread it keeps organized". Ada juga channel per topik yang memakai memori yang sama. (halaman produk, help center)
- **Tasks tab:** menampung task aktif, task yang disimpan untuk nanti, dan riwayat. Task yang butuh input pengguna ditandai, dan Duet memposting di thread utama saat task selesai atau butuh keputusan. (help center, The Decoder)
- **Kerja di latar belakang:** pengguna bisa menyerahkan tujuan lalu menutup aplikasi; Claude terus bekerja dan memberi tahu saat hasil siap ditinjau. (halaman produk)
- **Check-in berkala, bukan terus-menerus:** aplikasi yang terhubung dicek setiap beberapa jam, dan thread yang sepi ditindaklanjuti (help center). DataCamp menulis alasannya: tiap pengecekan memakai limit paket.
- **Notifikasi menunggu jeda:** Duet "waits for a lull in the conversation before sending notifications", dan pengguna bisa mengaturnya dengan standing rules. (The Decoder)
- **Kendali:** decision cards, standing rules, dan browser handoff (halaman webinar resmi). Langkah berisiko seperti pembayaran atau penghapusan tetap minta persetujuan eksplisit, dan ada sistem terpisah berbasis classifier yang mencocokkan langkah yang direncanakan dengan permintaan pengguna. (The Decoder)
- **Penyelesaian task:** DataCamp melaporkan "only you can mark a task complete". Sumber resmi yang menyatakan ini belum ditemukan.

### Inferensi dari perilaku yang terlihat (bukan fakta terdokumentasi)

- Tiap task tampak punya percakapan kerja sendiri yang bisa dilanjutkan di kemudian hari, terpisah dari thread utama.
- Thread utama tetap cepat menjawab saat task berjalan, dan hanya menerima ringkasan; laporan lengkap tinggal di task.

### Rancangan hybrid untuk MonoHarness

Gabungan: task persisten (pola yang terlihat di Duet) + worker konteks segar (Claude Code, `fork_turns: none` di Codex) + rem deterministik di valve.

1. **Task sebagai objek event-sourced di core.** Saat ini core belum punya `task_id` (dicek di repo publik). State yang diusulkan: `Suggested → Active → WaitingOnOwner → WaitingOnOther/Blocked → ReadyForReview → Done/Cancelled`. Hanya owner yang boleh memindahkan ke `Done`, mengikuti gaya invariant "only the owner" di ARCHITECTURE.md.
2. **WorkingMemory per task, bukan per soul.** `WorkingMemoryState` yang sekarang per soul dijadikan per `task_id`. Inilah "working context" yang diwariskan ke worker.
3. **Worker per task yang bisa dilanjutkan, tapi tiap episode mulai segar.** Melanjutkan task tidak memutar ulang transkrip penuh (pola resume Claude Code), tapi merakit ulang konteks dari WorkingMemory task + ringkasan episode terakhir + prefix stabil. Ini cocok dengan cara MonoHarness yang sudah merakit ulang konteks tiap wake, dan lebih hemat token dibanding resume transkrip penuh. Acuan mekanisme lanjutan: `followup_task` di Codex dan `resume` dengan `task_id` di OpenHands.
4. **Soul tetap responsif.** Wake soul tidak pernah menjalankan loop tool panjang; ia hanya bercakap, membuat atau memperbarui task, dan meneruskan hasil. Hasil worker masuk antrean sebagai event.
5. **Dua lapis laporan.** Laporan lengkap disimpan di task; soul hanya menyampaikan inti. Kapan disampaikan diputuskan gate dan valve: segera, menunggu jeda percakapan, atau masuk digest sesuai `quiet_hours`/`digest_hours_local`.
6. **Check-in = expectation cron per task.** Pakai expectation yang sudah mendukung cron + timezone. Pengecekan deterministik (hash atau polling) jalan duluan; model baru dipanggil kalau ada perubahan, supaya biaya check-in tidak menumpuk.
7. **Persetujuan lewat soul.** Worker tidak bisa bertanya ke orang. Aksi yang butuh izin menghasilkan receipt `held`, task pindah ke `WaitingOnOwner`, dan soul menampilkan kartu keputusan. Standing rules = policy valve yang ditandatangani owner.
8. **Channel = place.** Konsep channel Duet sudah setara dengan place di MonoHarness, dengan memori soul yang sama.

Yang tidak diambil: apa pun yang tidak dipublikasikan tentang Duet; check-in berbasis model setiap kali (boros limit); dan task yang bisa ditandai selesai oleh worker sendiri.

### Tambahan eksperimen

- **D:** soul + worker per task yang persisten (lanjut dari WorkingMemory task), dibandingkan dengan **B** (worker sekali pakai).
- **H4:** setelah jeda panjang (misalnya 24 jam simulasi), D menyelesaikan lanjutan task dengan token lebih sedikit dan tingkat keberhasilan tidak lebih rendah dari B yang harus memulai ulang.
- **H5:** latensi jawaban soul selama ada task aktif tetap setara dengan saat tidak ada task.
- **Metrik tambahan:** keberhasilan lanjutan setelah jeda, token per lanjutan, latensi jawaban soul saat task berjalan, jumlah pesan ke pengguna per task, dan presisi pesan proaktif (berapa yang benar-benar perlu).

### Risiko tambahan

- Task persisten berarti check-in berulang. Tanpa pengecekan deterministik di depan, biayanya naik seiring jumlah task aktif.
- WorkingMemory per task punya batas ukuran (constraints ≤16, plan_steps ≤32, dst.). Task panjang bisa kehilangan detail; perlu diukur lewat kegagalan karena constraint hilang.

## Sumber

- https://www.anthropic.com/engineering/multi-agent-research-system
- https://code.claude.com/docs/en/subagents.md
- https://raw.githubusercontent.com/openai/openai-agents-python/main/docs/handoffs.md
- https://learn.chatgpt.com/docs/agent-configuration/subagents.md
- https://docs.langchain.com/oss/python/migrate/langgraph-supervisor.md
- https://hermesagent.com/docs/user-guide/features/delegation
- https://opencode.ai/docs/agents/
- https://docs.openhands.dev/sdk/guides/agent-delegation.md
- https://docs.letta.com/configuration/subagents
- https://learn.microsoft.com/en-us/agent-framework/workflows/orchestrations/magentic
- https://platform.claude.com/docs/en/build-with-claude/prompt-caching
- https://developers.openai.com/api/docs/guides/prompt-caching.md
- https://support.claude.com/articles/17631495
- https://claude.com/product/claude-duet
- https://claude.com/resources/webinars/meet-claude-duet
- https://the-decoder.com/anthropic-officially-launches-claude-duet-in-more-than-150-countries-without-a-waitlist/
- https://techcrunch.com/2026/10/22/claude-duet-app-is-anthropics-bet-on-agents/
- https://www.datacamp.com/blog/claude-duet
