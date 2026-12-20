# Change: Reasoning per putaran sebagai blok collapse seperti tool call

## Why

Di chat, satu label "Thinking · 43s" mencakup semua putaran loop agen, dan teks reasoning
setelah tool call tetap memakai label lama. Pengguna tidak bisa membedakan putaran, dan timer
terlihat seperti satu reasoning yang sangat panjang.

## What Changes

- Setiap putaran model menghasilkan satu blok reasoning sendiri, dengan gaya collapse/expand yang
  sama dengan blok tool call, dan urutan kronologis di antara tool call.
- Timer blok mulai dari 0s di setiap putaran dan berhenti saat putaran itu selesai.
- Blok selesai menampilkan durasi akhir; blok aktif menampilkan durasi berjalan.

## Impact

Web: renderer bagian giliran (reasoning, tool), fold giliran di `crates/web` bila batas putaran belum dikirim.
