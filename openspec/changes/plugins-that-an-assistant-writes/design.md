# Design

- **A plugin like any other.** The file is served over Waist-2 by a hidden command of this program, so
  Guardrails, receipts, settings and removal work without a special case.
- **JavaScript in an own engine, not Node or Python.** Neither is on every computer, and both can read
  files and start programs. The engine offers the file only `mono.fetch`, `secret`, `get`, `set`,
  `hmacSha256` and `base64`.
- **The card is written by the program, not by the model.** Hosts and powers come from the file as the
  engine reads it. The card carries the hash of the draft; another draft needs another card.
- **Keys go from the card to `secrets.toml`.** Their names begin with the id of the plugin.
- **Sign-in by device code only.** It needs no address on the internet for a desktop program.
- **One place decides which keys a plugin gets** (`plugin_keys.rs`), for starts, readiness checks and
  sign-ins alike.
