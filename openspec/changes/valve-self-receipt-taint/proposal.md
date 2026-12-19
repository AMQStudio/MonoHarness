# Change: Hasil alat internal gateway tidak mencemari aksi owner

## Why

Uji langsung main 5d4cad29 (valve `enforcing`): owner minta "Bisa buatkan bot baru ?". Agen
membaca daftar soul, config, langganan, dan status lewat alat `system.*`; setelah itu
`valve.taint.quarantine` menolak `system.soul_manage` dan dua `system.interaction_request`
(`refuse: taint_blocked`). Receipt dari gateway sendiri diperlakukan sebagai data luar yang
tercemar. Model hanya menerima "refused" plus baris samar `valve_live: daily_cap_remaining=8
taint_gating=active`, lalu berputar 7 panggilan model (~180 detik) menebak penyebabnya.

## What Changes

- Receipt alat `system.*` yang hanya membaca state gateway sendiri (soul list, config inspect,
  subscription info, status diagnose) tidak menaikkan taint giliran. Taint tetap naik untuk
  konten luar (pesan pihak lain, web, file, output plugin).
- Penolakan valve dikirim ke model sebagai receipt terstruktur: aturan, alasan dalam bahasa
  biasa, dan instruksi tegas: jangan ulangi aksi yang sama, jelaskan ke pengguna atau minta
  persetujuan. Baris `valve_live` yang samar tidak lagi dipakai sebagai satu-satunya petunjuk.
- Giliran yang mendapat penolakan sama dua kali berhenti dan menjelaskan, bukan memanggil
  model lagi.

## Impact

Rust: `crates/gateway` (valve taint, receipt ke konteks model), `crates/reason` (format receipt penolakan). Tidak ada perubahan wire Waist-2.
