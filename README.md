<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg">
  <img alt="MonoHarness" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" width="320">
</picture>

<h1>MonoHarness</h1>

<p><strong>The open-source autonomous agent harness for Mono.</strong></p>

<p>
  <a href="#quick-install"><strong>Install</strong></a> ·
  <a href="#getting-started">Quickstart</a> ·
  <a href="docs/README.md">Docs</a> ·
  <a href="ARCHITECTURE.md">Architecture</a> ·
  <a href="CONTRIBUTING.md">Contributing</a> ·
  <a href="https://github.com/AMQStudio/MonoHarness/releases">Releases</a>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/Code%20License-Apache--2.0-41413E?style=for-the-badge" alt="License: Apache-2.0"></a>
  <a href="TRADEMARK.md"><img src="https://img.shields.io/badge/Brand%20%26%20Logos-All%20Rights%20Reserved-111111?style=for-the-badge" alt="Trademarks: All Rights Reserved"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-Edition%202024-BBB8B0?style=for-the-badge" alt="Rust Edition 2024"></a>
</p>

</div>

**MonoHarness** (`mono` / `monoharness`) is a deterministic, local-first autonomous agent runtime written in Rust. Built around a tiny, inspectable four-layer core (`Bodies ↔ Gateway ↔ Valve ↔ Core`), every action emits one of five explicit outcomes (`done`, `refused`, `held`, `failed`, `unknown`) — with zero hidden prompts, zero unattributed state, and zero silent failures across boundaries.

Use any model provider you want — OpenAI, Anthropic, Google Gemini, OpenRouter, DeepSeek, Groq, Ollama, vLLM, or your own custom OpenAI-compatible endpoint. Switch models with `/model` and live auto-discovered reasoning depth with `/effort` — no code changes, no vendor lock-in.

<table>
<tr><td><b>A fast, real terminal interface</b></td><td>Full monochrome Ratatui TUI with live setup wizard, slash-command autocomplete, interactive <code>/effort</code> selector (auto-discovered via <code>/models</code> &amp; <code>models.dev</code>), RBAC toggle matrix, live trace inspector (<code>Ctrl+O</code>), and mouse + keyboard navigation.</td></tr>
<tr><td><b>Lives where you do</b></td><td>Terminal CLI/TUI, Telegram, WhatsApp, and extensible Waist-2 plugins (<code>workspace</code>, <code>web-search</code>, <code>pdf-reader</code>, <code>mcp-bridge</code>, <code>voice</code>, <code>a2a-bridge</code>, <code>ros2-bridge</code>) — all coordinated by a single Gateway runtime.</td></tr>
<tr><td><b>Event-sourced memory &amp; neural gating</b></td><td>SQLite WAL <code>hot.db</code>, FTS5 full-text search, HNSW vectors, local <code>EmbeddingGemma 2</code> (256d) sidecar support, V3 Neural Cognitive Controller (36d features, <code>W_fast</code> plasticity, <code>head.world_pred</code>), and deterministic offline replay.</td></tr>
<tr><td><b>Formally verified safety (Valve)</b></td><td>Four-Door Check (<code>inbound</code> / <code>context</code> / <code>action</code> / <code>memory_write</code>) enforced by Cedar policies + <code>cvc5</code> SMT proofs on load, <code>R0..R3</code> risk approvals, taint quarantine, zero-interference <code>VisibleScope</code> (<code>Δ_NI == 0</code>), and synchronous <code>hard_forget</code> erasure.</td></tr>
<tr><td><b>Zero lock-in, works with any relay</b></td><td>26+ built-in catalog providers plus <code>+ Custom Provider</code> in the setup wizard, automatic 3-level OpenAI-compatible payload fallback for third-party proxies, and strict secret isolation in <code>secrets.toml</code> (0600).</td></tr>
</table>

---

## What you get

- **Your keys, your machine.** MonoHarness never resells tokens or locks you to a hosted backend. Bring your own API keys or local Ollama / vLLM / llama.cpp models.
- **Inspectable by design.** Replay any recorded session offline with zero model calls (`mono replay`) and verify bit-identical decisions, or inspect every gate decision (`mono log --explain <id>`).
- **Clean plugin boundary.** Every messaging adapter and tool capability runs as an isolated Waist-2 (`monoagens.body.v1`) NDJSON JSON-RPC process, verified by the black-box conformance suite (`mono conformance`).
- **Truly open code.** Source code is Apache-2.0 licensed. If you want to take it in a different direction, fork it under your own branding (see [Trademarks and forks](#trademarks-and-forks)).

---

## Quick Install

### Linux, macOS, WSL2

```bash
curl -fsSL https://amqs.net/install.sh | bash
```

*(Direct GitHub mirror — identical script:)*

```bash
curl -fsSL https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.sh | bash
```

### Windows (native, PowerShell)

```powershell
irm https://amqs.net/install.ps1 | iex
```

*(Direct GitHub mirror:)*

```powershell
irm https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.ps1 | iex
```

The installer downloads the verified release binary for your platform (falling back automatically to a Cargo source build if no prebuilt asset exists yet for your architecture) and installs `mono`, `monoharness`, and `monoagens` into `~/.local/bin` (`%LOCALAPPDATA%\MonoHarness\bin` on Windows).

After installation:

```bash
mono              # Launch the interactive TUI (runs first-time Setup Wizard automatically)
mono update       # Upgrade to the latest release anytime
```

### Build from source

Requires Rust stable (Edition 2024):

```bash
git clone https://github.com/AMQStudio/MonoHarness.git
cd MonoHarness
source "$HOME/.cargo/env"
cargo build --release -p monoagens-cli
./target/release/monoagens
```

---

## Getting Started

```bash
mono                          # Interactive TUI — chat, /settings, /model, /effort, /log
mono update                   # Update MonoHarness to the latest release
mono update --check           # Check if a newer release is available
mono update --from-source     # Update directly from GitHub `main`
mono chat --interactive       # Minimal line-by-line terminal REPL
mono serve                    # Run persistent multi-body Gateway daemon (Telegram, WhatsApp, etc.)
mono plugin list              # Inspect installed / configured Waist-2 plugins
mono pair whatsapp            # Run interactive pairing for a messaging adapter
mono log --explain <id>       # Explain why Core woke or stayed silent for an event
mono replay                   # Offline deterministic replay with zero model calls
mono approvals list           # Inspect pending R2/R3 approval holds
mono conformance --help       # Run black-box Waist-1 / Waist-2 conformance suites
```

*(All commands work identically as `mono`, `monoharness`, or `monoagens`.)*

---

## CLI vs Messaging Quick Reference

Start the terminal UI with `mono`, or run `mono serve` and talk to your agent over Telegram or WhatsApp.

| Action | TUI (`mono`) | Messaging (`mono serve`) |
|---|---|---|
| Start chatting | `mono` | Configure adapter + `mono serve`, then message the bot |
| First-time / provider setup | `/setup` or `/provider` | Edit `monoagens.toml` & `secrets.toml` |
| Switch model | `/model` | `/model` (owner) |
| Choose reasoning effort | `/effort` (interactive model-aware selector) | `/effort <level>` (owner) |
| Open settings & RBAC | `/settings` (`Ctrl+K` command palette) | Owner concierge tools |
| Inspect trace / why | `Ctrl+O` or `/log` | `mono log --explain <id>` |
| Switch or search chats | `/chats` or `Ctrl+B` sidebar | Separate per-room / DM places |
| Retry last turn | `/retry` | Re-send or `/retry` |
| Check token usage & budget | `/usage` or `/status` | `/status` |
| Upgrade binary | `mono update` | `mono update` |

---

## Architecture

MonoHarness is governed by canonical specifications in [`openspec/specs/`](openspec/specs/) ([7-domain index](openspec/specs/INDEX.md)), with architectural invariants pinned in [`ARCHITECTURE.md`](ARCHITECTURE.md).

```text
Plugins — Adapters & Capabilities (plugins/, sdk/, examples/)
   │  NDJSON JSON-RPC 2.0 (Waist-2: monoagens.body.v1)
   ▼
Gateway (crates/gateway) ── κ(b,a) identity · <=256 KiB strip · Tool RAG · EmbeddingGemma 2 (256d)
   │  Four-Door Check (inbound / context / action / memory_write)
   ▼
Valve (crates/valve)     ── Cedar + cvc5 SMT proof · H_act · taint quarantine · quiet hours
   │
   ▼
Core + Store + Reason    ── Event-sourced SQLite WAL · V3 Neural Controller (36d, W_fast) · Replay
```

### Documentation

| Guide | What's Covered |
|---|---|
| [`ARCHITECTURE.md`](ARCHITECTURE.md) | System invariants, four-layer boundaries, and replay guarantees |
| [`docs/README.md`](docs/README.md) | Full documentation index |
| [`docs/messaging-bodies.md`](docs/messaging-bodies.md) | Telegram, WhatsApp, and multi-channel Gateway setup |
| [`docs/waist2.md`](docs/waist2.md) | Waist-2 (`monoagens.body.v1`) plugin protocol & clean-room SDKs (Rust, TS, Python) |
| [`docs/valve.md`](docs/valve.md) | Cedar policies, `cvc5` SMT verification, taint quarantine, and `R0..R3` approvals |
| [`docs/conformance.md`](docs/conformance.md) | Black-box Core & Body conformance runner (`B-MUST`, `C-MUST`) |
| [`docs/lab-datasets.md`](docs/lab-datasets.md) | Offline ablation harness, dataset converters, and empirical evaluation |
| [`openspec/specs/INDEX.md`](openspec/specs/INDEX.md) | Canonical OpenSpec behavior specification index |

<details>
<summary><strong>Workspace Crates, Plugins &amp; Developer Verification Commands</strong></summary>

| Directory | Contents |
|---|---|
| [`crates/protocol/`](crates/protocol/) | Waist-1 & Waist-2 (`monoagens.body.v1`) types, OpenRPC, JSON Schemas |
| [`crates/core/`](crates/core/) | Deterministic decision loop, `VisibleScope`, V3 Neural Controller, Two-Epoch Replay |
| [`crates/store/`](crates/store/) | SQLite `hot.db`, FTS5, `usearch` HNSW vectors, checksummed snapshots, `hard_forget` |
| [`crates/reason/`](crates/reason/) | Multi-dialect model providers, live `models.dev` discovery, Spotlighting, `EmbeddingGemma 2` |
| [`crates/valve/`](crates/valve/) | Cedar + `cedar-policy-symcc` (`cvc5`), `R0..R3` approvals, taint quarantine, RBAC |
| [`crates/gateway/`](crates/gateway/) | Single Core-owner runtime, `κ(b, a)` linking, `XChaCha20Poly1305` attachments, admin socket |
| [`crates/tui/`](crates/tui/) | Ratatui terminal operator UI |
| [`crates/cli/`](crates/cli/) | `mono` / `monoharness` / `monoagens` CLI (`tui`, `chat`, `serve`, `update`, `log`, `replay`, `plugin`, ...) |
| [`crates/conformance/`](crates/conformance/) | Black-box `monoagens-conformance` TCK runner |
| [`crates/lab/`](crates/lab/) | Evaluation harness, ablation runner, and benchmark converters |
| [`plugins/`](plugins/) | `kit`, `cli`, `telegram`, `whatsapp`, `web-search`, `workspace`, `pdf-reader`, `mcp-bridge`, `voice`, `a2a-bridge`, `ros2-bridge`, `sim-actuator` |
| [`sdk/`](sdk/) | Clean-room Waist-2 SDKs for Rust, TypeScript, and Python |

```bash
source "$HOME/.cargo/env"
cargo test -p monoagens-protocol -p monoagens-store -p monoagens-reason -p monoagens-core
cargo test -p monoagens-valve -p monoagens-gateway -p monoagens-tui -p monoagens-cli
cargo clippy --workspace --all-targets -- -D warnings
```

</details>

---

## Brand Identity & Logo System

The Continuum brand kit in [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) ships two official marks built on the same warm monochrome visual system:

| Mark | Preview | Purpose |
|---|---|---|
| **Harness** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg"><img alt="Harness logo" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" height="28"></picture> | Open-source runtime, Waist-2 protocol, Gateway, Valve, and operator harness (`MonoHarness`) |
| **Mono** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-light.svg"><img alt="Mono logo" src="assets/Mono_Brand_Kit/02_Logo/PNG/mono-lockup-gradient-on-light.png" height="28"></picture> | The **Mono** personal AI companion product & ecosystem (*"Intelligence on your side"*) |

Palette ([`Mono_Brand_Board.png`](assets/Mono_Brand_Kit/01_Brand_Board/Mono_Brand_Board.png)): `Carbon #111111` · `Graphite #41413E` · `Silver #BBB8B0` · `Ivory #E7E5DD` · `Paper #FAF9F6` · Typography: **Figtree**.

---

## Contributing

We have limited review capacity. Small, focused bug fixes are the most likely to be merged. Features require an approved discussion or OpenSpec proposal first.

- Read [`CONTRIBUTING.md`](CONTRIBUTING.md) before reporting a bug or opening a pull request.
- Report bugs in [Issues](https://github.com/AMQStudio/MonoHarness/issues).
- Put feature ideas in [Discussions](https://github.com/AMQStudio/MonoHarness/discussions).

---

## License

The source code and technical documentation in this repository are licensed under the **[Apache License, Version 2.0](LICENSE)** (`Copyright © 2026 Abdul Muqsith (AMQStudio)`).

The **Figtree** font files in [`assets/Mono_Brand_Kit/03_Font/Figtree/`](assets/Mono_Brand_Kit/03_Font/Figtree/) are licensed separately under the [SIL Open Font License 1.1](assets/Mono_Brand_Kit/03_Font/Figtree/OFL.txt).

## Trademarks and forks

In accordance with **Section 6 of the Apache License 2.0**, the open-source license applies **only to the source code**. It does not grant any rights to **Abdul Muqsith (AMQStudio)**'s trademarks, branding, or trade dress — including the **Mono**, **MonoHarness**, **MonoAgens**, and **Harness** names, the **Continuum** symbol, wordmarks, lockups, and brand board under [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/).

If you fork, redistribute, or build on MonoHarness's source code:

- **Use your own branding.** Remove the brand kit assets and replace the Mono, MonoHarness, MonoAgens, and Harness names, wordmarks, and logos in any public fork, redistributed build, website, package, or app listing.
- **Be explicitly clear that your project is unofficial.** Do not use our names, wordmarks, logos, or branding in a way that suggests official status, affiliation, or endorsement by Abdul Muqsith (AMQStudio).

Using our trademarks or brand assets in a way that implies official status or affiliation is trademark infringement. See [`TRADEMARK.md`](TRADEMARK.md) and [`assets/Mono_Brand_Kit/LICENSE.md`](assets/Mono_Brand_Kit/LICENSE.md) for the full branding policy.
