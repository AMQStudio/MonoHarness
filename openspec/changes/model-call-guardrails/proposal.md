# Change: Panggilan model yang efisien tanpa pemutusan paksa: adapter tepat, telemetri, prompt ramping

## Why

Uji langsung dengan Palepale `deepseek-v4.1-flash-1214`:
- Membuat kalkulator HTML: model menulis seluruh kode di dalam reasoning lalu memeriksanya baris
  per baris selama ~294 detik (~25k token) sampai owner membatalkan.
- Event `model_call` hanya dicatat setelah selesai; panggilan yang dibatalkan tidak meninggalkan
  jejak, jadi tidak bisa didiagnosis.
- Prompt sistem 12.991 token untuk "Hello"; setiap putaran loop mengirim ulang 13–18k token.
- UI menulis "Thinking" juga saat sebenarnya menunggu provider.

## What Changes

Prinsip (keputusan owner): **tidak ada hard cancel**. Ada model yang memang berpikir lama;
runtime tidak memotong reasoning atau stream secara otomatis. Yang diperbaiki adalah cara
adapter berbicara dengan endpoint, supaya model mendapat parameter yang benar sejak awal.

- Adapter mengirim parameter reasoning dalam bentuk asli provider/keluarga model (mis. DeepSeek
  `reasoning_effort` none/low/high/max dan `thinking`), memakai level hasil discovery, dan
  tidak mengirim parameter yang tidak didukung (mis. `temperature` saat `temperature: false`).
- Batas output memakai nilai yang dilaporkan provider (`default_max_output_tokens`,
  `max_output_tokens`), bukan nilai tebakan.
- Stream: koneksi yang putus di level transport (bukan reasoning yang lama) dilanjutkan dengan
  retry sesuai flag retry provider. Tidak ada batas waktu token pertama atau stream diam yang
  membatalkan giliran.
- UI membedakan "menunggu provider" (belum ada token) dari "berpikir" dan menampilkan durasi
  berjalan; berhenti hanya lewat tombol Stop milik pengguna.
- Prompt sistem: rencana singkat di reasoning, artifact dan kode ditulis langsung lewat tool.
- `model_call` dicatat untuk setiap panggilan, termasuk gagal/dibatalkan pengguna: latensi,
  waktu token pertama, token input/output/reasoning, alasan selesai, parameter effort yang
  benar-benar dikirim.
- Audit ukuran prompt sistem; bagian yang tidak relevan untuk giliran dimuat sesuai kebutuhan.

## Impact

Rust: `crates/reason` (genai_adapter, stream), `crates/gateway` (provider, event model_call, prompt). Web: status menunggu provider. `docs/model-registry.md`.
