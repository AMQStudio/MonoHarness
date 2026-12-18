# webui-first Delta Spec

## MODIFIED Requirements

### Requirement: Backend-owned ActiveTurnRegistry and client reload restoration
`ActiveTurnRegistry` (keyed by `(soul_id, place)`, `TOMBSTONE_TTL = 60s`) SHALL drive turns independently of HTTP/SSE disconnects via `GET /api/turns/active` and `GET /api/turns/{turn_id}/stream`, and `GET /api/events/stream` SHALL emit turn and approval lifecycle events. The SPA SHALL persist active soul/place and scroll and re-attach on reload. Re-attach MUST replay the per-turn durable event log after the client cursor instead of synthesizing events from state.

#### Scenario: Reload mid-turn re-attaches stream without losing progress
- **WHEN** the browser reloads while a turn is running or switches sessions and returns
- **THEN** the client restores the active place/scroll and re-attaches via `GET /api/turns/{turn_id}/stream`

#### Scenario: Reconnect dengan cursor me-replay ekor yang tepat
- **WHEN** klien yang terakhir menerima `seq = 41` reconnect dengan `?after=41` dan log masih memuat seq 42–57
- **THEN** server mengirim tepat event 42–57 berurutan lalu event live, dan view klien sama dengan klien yang tidak pernah putus

### Requirement: Persistent web turn traces, duplicate assistant dedup, and retry cancel
`TurnDriver` SHALL persist turn traces atomically to `<data_dir>/web_turn_traces.json` as turn metadata plus a compacted durable event log whose fold MUST equal the last live view. `messages_handler` SHALL merge traces onto matching assistant turns, synthesize error cards for failed turns without `chat.speak`, and deduplicate consecutive identical assistant echoes. `regenerate` SHALL cancel any active turn on that place before retrying.

#### Scenario: Reload restores thinking/errors without duplicates and retry cancels stale turns
- **WHEN** a turn completes with reasoning or fails without `chat.speak` and the browser reloads, or the user triggers `regenerate`
- **THEN** persisted thinking/tool calls or synthesized error cards restore without consecutive duplicate assistant bubbles, and retrying cancels any lingering active turn first

## ADDED Requirements

### Requirement: Cursor resume dan resync
Server SHALL menerima cursor `?after=<seq>` atau header `Last-Event-ID` pada `GET /api/turns/{turn_id}/stream`. Bila cursor tidak tercakup buffer, server SHALL mengirim satu `resync` berisi view penuh turn. Langganan live MUST dibuat atomik terhadap pengambilan replay. Putus koneksi MUST NOT membatalkan turn.

#### Scenario: Cursor di luar buffer jatuh ke resync
- **WHEN** klien reconnect dengan `?after=3` sementara entri tertua di buffer adalah seq 900
- **THEN** server mengirim satu `resync` berisi seluruh parts dan status turn, lalu event live dengan seq lebih besar dari `resync.seq`

### Requirement: Event yang tertinggal menghasilkan resync
Stream turn MUST NOT melewati event secara diam-diam. Bila penerima broadcast tertinggal (`Lagged`) di stream turn maupun di forwarder antrean place sibuk, server SHALL mengirim `resync` berisi view terbaru lalu melanjutkan event live setelah `resync.seq`.

#### Scenario: Banjir event pada klien lambat
- **WHEN** klien lambat membuat penerima broadcast tertinggal selama turn dengan puluhan tool call
- **THEN** klien menerima satu `resync` dan view akhirnya memuat semua part tanpa reload

### Requirement: Kontrak event turn berversi dengan seq durable
Stream turn SHALL memakai envelope `{v, turn_id, seq, ts, ev}`. `turn.status` dan `part.upsert` SHALL durable, menaikkan `seq`, dan dikirim dengan SSE `id:`. `part.delta` dan `turn.activity` SHALL ephemeral, tanpa `id:`, dan tidak dipersist. `part.upsert` MUST idempotent per `part.id` dan upsert terakhir MUST autoritatif atas delta.

#### Scenario: Snapshot menang atas delta
- **WHEN** klien menerima delta teks untuk `speech:3` lalu `part.upsert` final `speech:3` yang berbeda dari gabungan delta
- **THEN** teks yang dirender sama persis dengan upsert final tanpa duplikasi

#### Scenario: Event ephemeral tidak menggeser cursor
- **WHEN** klien menerima `part.upsert` seq 10 lalu 200 `part.delta` dan putus
- **THEN** klien reconnect dengan `after=10` dan memperoleh draft berjalan sebagai part `running`

### Requirement: Satu fungsi fold untuk live, reattach, dan riwayat
Server SHALL menghitung view turn (`status`, `parts`) dengan satu fungsi murni `fold` yang dipakai inkremental oleh registry live, reattach, dan loader riwayat. Kit SHALL memakai port TypeScript yang lulus golden fixture yang sama. Posisi part MUST ditentukan oleh seq upsert pertamanya.

#### Scenario: Live sama dengan reload
- **WHEN** turn berisi opening, dua tool, pertanyaan, jawaban, background job, artefak, dan jawaban final selesai lalu halaman di-reload
- **THEN** urutan dan status `[id, kind, status]` setiap part setelah reload identik dengan live

### Requirement: Status terminal menutup part yang belum final
Saat status turn menjadi terminal, fold MUST menandai setiap part yang belum final sebagai `incomplete` dengan alasan `cancelled` atau `turn_failed`, sehingga tidak ada item "In progress" tersisa.

#### Scenario: Turn gagal saat task dan tool berjalan
- **WHEN** turn berakhir `failed` saat part `tasks` memuat langkah berjalan dan satu tool `running`
- **THEN** part terkait berstatus `incomplete` alasan `turn_failed` live maupun setelah reload

### Requirement: Riwayat dari fold
`GET /messages` SHALL mengembalikan `status` dan `parts` pesan asisten dari `fold` trace, dan untuk turn yang masih berjalan MUST memakai view registry live. Data chat dari sebelum change ini SHALL dihapus saat rollout dan MUST NOT dibaca oleh kode apa pun.

#### Scenario: Riwayat saat turn aktif memuat parts
- **WHEN** klien memanggil `GET /messages` saat turn menunggu jawaban pertanyaan kedua
- **THEN** pesan asisten turn itu memuat kedua part `question` dan part sebelumnya, identik dengan view live

### Requirement: Union Part tertutup dan status tool tertutup
Setiap part SHALL salah satu dari `speech`, `reasoning`, `summary`, `tool`, `tasks`, `job`, `question`, `approval`, `artifact`, `media`, `retry`, `notice`. Part `tool` SHALL memakai state tertutup `pending | running | awaiting_approval | completed | error | denied | cancelled`. Ringkasan grup MUST menampilkan hitungan per state, bukan total sebagai jumlah gagal.

#### Scenario: Ringkasan grup campuran
- **WHEN** grup aktivitas berisi lima tool `completed` dan satu `error`
- **THEN** ringkasan menampilkan lima sukses dan satu gagal, bukan "6 Failed"

### Requirement: Reasoning sebagai part
Reasoning model SHALL di-upsert sebagai part `reasoning` per langkah model dengan `model_ms`. Durasi "Thought for" MUST NOT menyertakan waktu menunggu user. Klien MUST NOT menggabungkan reasoning di luar parts.

#### Scenario: Durasi berpikir mengabaikan waktu tunggu
- **WHEN** model berpikir 20 detik, menunggu jawaban user 2 menit, lalu berpikir 10 detik
- **THEN** "Thought for" menampilkan 30 detik live maupun setelah reload

### Requirement: Retry dan error provider sebagai part
Retry provider SHALL tampil sebagai part `retry` dan MUST NOT menghapus speech yang sudah committed; hanya draft langkah berjalan yang ditandai `incomplete` alasan `retried`. Error provider SHALL tampil sebagai part `notice`. Klien MUST NOT memakai buffer tambalan teks (`retryFallbackText`).

#### Scenario: Retry setelah opening
- **WHEN** model sudah mengucapkan opening, lalu panggilan provider berikutnya gagal 5xx dan di-retry dengan sukses
- **THEN** opening tampil sekali, part `retry` tampil di posisinya dengan state `resumed`, dan live sama dengan reload

### Requirement: HITL tidak menutup stream turn
Park untuk approval, pertanyaan, atau background job SHALL dinyatakan sebagai `turn.status = requires_action` dengan `reason`, dan stream MUST tetap terbuka sampai status terminal. Server MAY menutup koneksi idle tanpa mengubah status turn, dan klien SHALL reconnect dengan cursor.

#### Scenario: Menjawab pertanyaan tanpa reconnect
- **WHEN** turn menunggu jawaban pertanyaan dan user mengirim jawaban
- **THEN** status kembali `running` di stream yang sama dan klien tidak membuka request stream kedua

#### Scenario: Koneksi idle diputus server
- **WHEN** turn menunggu background job lebih lama dari batas idle koneksi
- **THEN** status turn tetap `requires_action` dan klien reconnect dengan `after=<last_seq>`

### Requirement: Status line berbasis aktivitas nyata
Kit SHALL menampilkan satu baris status turn aktif yang diturunkan murni dari status, parts, dan `turn.activity` terbaru, berisi aktivitas nyata dan timer. Saat menunggu background job, indikator dengan durasi MUST selalu tampil. Server SHALL mengirim `turn.activity` saat aktivitas berubah dan sebagai heartbeat saat idle.

#### Scenario: Menunggu background job
- **WHEN** turn parkir dengan alasan `background_job` selama 72 detik
- **THEN** status line menampilkan logo Mono dan "Waiting · 1:12" yang berdetak, live maupun setelah reload

### Requirement: Satu renderer pesan asisten berbasis parts
Store dan kit SHALL merepresentasikan pesan asisten sebagai `{id, role, turn_id, status, parts}` dan merender semua kartu hanya dari `parts` lewat satu renderer. Kartu question dan approval MUST dirender dari part. Jalur model legacy (`orderedTurnId`, `questions`/`tool_calls`/`steps` sebagai sumber render) MUST dihapus setelah fold tersedia.

#### Scenario: Dua pertanyaan berurutan
- **WHEN** model mengajukan pertanyaan pertama, user menjawab, lalu model mengajukan pertanyaan kedua di turn yang sama
- **THEN** kedua kartu tampil live (pertama answered, kedua menunggu) dan identik setelah reload

### Requirement: Segmen aktivitas dan kartu task dipin
Kit SHALL mengelompokkan part aktivitas berurutan di antara speech atau kartu interaktif menjadi segmen collapsed dengan ringkasan, sebagai fungsi murni dari parts. Selama turn belum terminal, part `tasks` turn itu SHALL dipin di atas composer; setelah terminal ia dirender di posisinya.

#### Scenario: Reload saat turn agent berjalan
- **WHEN** halaman di-reload saat turn menjalankan langkah 3 dari 5 task
- **THEN** kartu task tetap dipin dengan 2/5 selesai dan segmen sebelumnya tampil collapsed dengan ringkasan yang sama seperti live

### Requirement: Artefak inline dari part
Part `artifact` yang memenuhi syarat inline SHALL dirender inline di posisinya dalam iframe sandbox yang memvalidasi `event.origin` dan `event.source`, disertai kartu Preview/Download kecil. Refresh daftar artefak MUST dipicu oleh upsert part, bukan efek samping handler stream.

#### Scenario: Artefak HTML inline
- **WHEN** turn mengirim artefak `text/html` yang memenuhi syarat inline
- **THEN** artefak dirender inline beserta kartu Preview/Download, live maupun setelah reload

### Requirement: Batas kontrak dan proxy
Kontrak envelope SHALL menggantikan event SSE turn lama dalam satu rilis tanpa jalur legacy atau mesin kompatibilitas. Perubahan ini MUST NOT mengubah protokol Waist-2 dan MUST NOT menambah route HTTP yang dibutuhkan kit; satu-satunya route baru adalah ekspor metrics operator. Resume SHALL berfungsi hanya dengan query `?after=`.

#### Scenario: Kit melalui proxy MonoSaaS
- **WHEN** kit baru membuka stream turn melalui proxy MonoSaaS dan koneksi putus di tengah turn
- **THEN** kit reconnect lewat route yang sudah di-allow dengan `?after=<last_seq>` dan render identik dengan tanpa putus

### Requirement: Part metrics per turn
Setiap turn SHALL membawa satu part `turn.metrics` yang di-fold dari log event: token input (termasuk cached), cached, output, reasoning, jumlah panggilan model, retry, tool ok/gagal, `wall_ms`, `model_ms`, waktu tunggu user dan background, `cost_usd`, alias model, rute provider, dan effort. Nilai yang tidak dilaporkan provider MUST bernilai null, bukan estimasi. Part ini MUST NOT memengaruhi perilaku turn.

#### Scenario: Metrics identik live dan reload
- **WHEN** turn dengan tiga panggilan model, satu retry, dua tool sukses, satu tool gagal, dan satu pertanyaan selama 40 detik selesai lalu halaman di-reload
- **THEN** part `turn.metrics` memuat `model_calls = 3`, `retries = 1`, `tool_calls_ok = 2`, `tool_calls_failed = 1`, `waiting_user_ms` sekitar 40000, dan nilainya identik live maupun setelah reload

#### Scenario: Harga tidak diketahui
- **WHEN** provider tidak melaporkan biaya dan tidak ada `model.prices` untuk model itu
- **THEN** `cost_usd` bernilai null dan `cost_source` null

### Requirement: Ekspor metrics turn sebagai JSONL
Server SHALL menyediakan `GET /api/turns/metrics?since=<ms>` (auth owner) yang mengembalikan NDJSON satu baris per turn terminal berisi `turn_id`, `soul_id`, `place`, waktu mulai dan selesai, status, dan `metrics`, terurut menurut waktu selesai.

#### Scenario: Ekspor untuk analisis
- **WHEN** operator memanggil ekspor dengan `since` sebelum dua turn yang sudah selesai
- **THEN** respons berisi tepat dua baris JSON valid dengan metrics yang sama dengan part `turn.metrics` masing-masing turn

