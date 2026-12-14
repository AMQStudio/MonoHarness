<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg">
  <img alt="MonoHarness" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" width="320">
</picture>

<h1>MonoHarness</h1>

<p><strong>The open-source autonomous AI agent runtime powering Mono.</strong></p>

<p>
  <a href="#quick-install"><strong>Install</strong></a> ·
  <a href="#what-it-can-do">What It Does</a> ·
  <a href="#why-monoharness">Why MonoHarness</a> ·
  <a href="#getting-started">Quickstart</a> ·
  <a href="https://docs.amqs.net"><strong>Docs</strong></a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/Code%20License-Apache--2.0-41413E?style=for-the-badge" alt="License: Apache-2.0"></a>
  <a href="TRADEMARK.md"><img src="https://img.shields.io/badge/Brand%20%26%20Logos-All%20Rights%20Reserved-111111?style=for-the-badge" alt="Trademarks: All Rights Reserved"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Written%20in-Rust-BBB8B0?style=for-the-badge" alt="Written in Rust"></a>
</p>

</div>

**MonoHarness** (`mono` / `monoharness`) is a self-persistent, local-first autonomous AI agent written in Rust.

Unlike traditional chat agents that trap your AI inside disposable sessions and bloated rolling chat histories, **MonoHarness gives your agent one continuous, persistent memory** across your terminal, DMs, and group chats — while enforcing real privacy boundaries, verifiable permissions, and full inspectability in a single fast native binary.

---

## What it can do

<table>
<tr><td><b>One continuous memory — no disposable "sessions"</b></td><td>MonoHarness does not treat every new chat as a blank slate. Whether you open a fresh terminal thread, message it on Telegram, or come back weeks later on WhatsApp, it is the <b>same persistent agent</b> that remembers who you are, what you're working on, and what you promised — and if you tell it to forget something, it erases it everywhere.</td></tr>
<tr><td><b>Memory v4 &amp; Working Memory</b></td><td>Instead of stuffing raw chat transcripts into a slow, expensive rolling window, MonoHarness <b>assembles a fresh, bounded working context per turn</b> using hybrid recall (bounded Petrov recency + cosine + BM25 RRF + <code>memory.recall</code>), an event-sourced <code>[WORKING_MEMORY]</code> ledger that survives 30+ turns and compaction, out-of-the-box capability-triggered discipline (no manual role presets), and lossless technical compaction.</td></tr>
<tr><td><b>Just chat to configure &amp; manage it</b></td><td>You don't need to edit config files by hand. Tell your agent directly in chat — <i>"switch model to X"</i>, <i>"set quiet hours at 10 PM"</i>, <i>"install and configure the Telegram plugin"</i>, <i>"give admin role to Alex"</i>, or <i>"diagnose why a plugin stopped"</i> — and its built-in <b>System Concierge</b> inspects and applies changes live (protected by owner verification &amp; approvals).</td></tr>
<tr><td><b>Built natively for group chats &amp; DMs</b></td><td>Drop the same agent into active group chats without fear. It tracks who is speaking across platforms, knows when to stay quiet vs. step in naturally, enforces per-role permissions (<code>owner</code>, <code>admin</code>, <code>guest</code>, custom), and guarantees that private DM memories never leak into shared group rooms.</td></tr>
<tr><td><b>Multi-soul isolation &amp; hard forgetting</b></td><td>Run multiple isolated souls inside one process (each with its own event log, model pin, Valve/RBAC policy, language/timezone, and stdio plugin instances) plus opt-in shared <code>UserMemoryStore</code>. When you trigger <code>/reset</code>, <code>mono user-memory forget</code>, or <code>hard_forget</code>, MonoHarness scrubs matching records atomically across the default store, every live and cold extra soul store, and shared user memory—verified by raw disk byte scan.</td></tr>
<tr><td><b>WebUI-first single binary + VS Code-style plugin UI</b></td><td>Run <code>mono</code> and open your browser — zero Node.js runtime required. MonoHarness embeds a fast, animated WebUI following the official Mono Brand Kit (local owner register/login, animated Getting Started, multi-bot sidebar with profile photos, Claude.ai-style live thinking timeline &amp; interactive artifact split-pane, human-first LLM approval prompts, full 8-tab scoped settings with lightbulb guides, and sandboxed VS Code-style plugin UI contribution slots).</td></tr>
<tr><td><b>Plug in any channel, tool, or adapter</b></td><td>Connect messaging adapters (WebUI, Telegram, WhatsApp) and tools (Workspace, Web Search, any <b>MCP</b> server) via <code>mono plugin install</code> or WebUI Settings &rarr; Plugins. Every integration runs as an isolated plugin over an open JSON-RPC protocol (Waist-2) with clean-room SDKs in <b>Rust, TypeScript, and Python</b> (<code>AMQStudio/mono-sdk</code>), and can contribute sandboxed UI views directly into the WebUI.</td></tr>
<tr><td><b>Works with any AI model or custom relay</b></td><td>26+ built-in providers (OpenAI, Anthropic, Google Gemini, OpenRouter, DeepSeek, Groq, Ollama, vLLM, and more) plus <b>any custom OpenAI-compatible endpoint</b>. Switch models with <code>/model</code> and live auto-discovered reasoning depth with <code>/effort</code>.</td></tr>
<tr><td><b>Zero black boxes</b></td><td>Press <code>Ctrl+O</code> in chat or run <code>mono log --explain &lt;id&gt;</code> to see exactly why the agent spoke, stayed quiet, allowed a tool, or blocked an action. Replay past logs offline with zero LLM cost.</td></tr>
</table>

---

## Why MonoHarness?

Most agent harnesses are designed around **disposable chat sessions**, **rolling raw transcripts**, and **flat Markdown memory files**. That works for quick one-off coding tasks, but breaks down once you want one long-lived agent that operates across your personal DMs, shared group chats, and real tools.

**MonoHarness is engineered around a different architecture:**

| What matters in daily use | Traditional session &amp; file-based harnesses | **MonoHarness** |
|---|---|---|
| **Persistence model** | Session-centric — starting a new chat resets working state unless manually summarized or saved to global Markdown files (`MEMORY.md`) | **Truly self-persistent (sessionless).** One continuous event-sourced memory across all chats and platforms; never loses continuity when you open a new thread. |
| **Context management** | Traditional rolling chat-history window (token cost grows every turn, early facts scroll off, quality degrades on long threads) | **Dynamic working-context assembly.** Builds a fresh, bounded context per turn from recalled memories, commitments, and recent room activity — fast and consistent over months. |
| **Configuring &amp; operating the agent** | Mostly manual config file edits or separate CLI setup commands | **Conversational self-administration.** Ask the agent directly in chat to change settings, manage plugins, configure roles/RBAC, or diagnose status — gated by owner approvals. |
| **Private DM vs. group chat privacy** | Global memory files are typically shared across chats unless you split separate profiles or configure external memory services | **Scoped per audience &amp; room at the runtime layer.** One agent serves both private DMs and group chats with structural isolation so DM facts never leak into shared rooms. |
| **Group chat behavior** | Usually relies strictly on `@mention` / command triggers or calls the LLM on every message | **Adaptive wake &amp; silence gating.** Decides when to stay quiet, when to reply, and when to follow up naturally — saving tokens and avoiding group-chat noise. |
| **Permissions &amp; safety** | Relies primarily on command approval prompts, pattern allowlists, or system-prompt instructions | **Four-door policy valve outside the LLM.** Combines RBAC, formally verified policy rules on load, risk-tiered approvals, quiet hours, and taint tracking against prompt injection. |
| **Extensibility &amp; footprint** | Often ties tools into one heavy Python/Node runtime environment | **Single native Rust binary + open plugin protocol.** Instant startup, low memory, easy `mono update`, and isolated plugins/adapters writable in Rust, TypeScript, or Python. |

> **In short:** MonoHarness is built for people who want **one continuously persistent agent** they can talk to anywhere (terminal, DMs, group chats), configure just by chatting, extend with any plugin or adapter, and trust with real privacy and permission boundaries.

---

## Quick Install

### Linux, macOS, WSL2

```bash
curl -fsSL https://mono.amqs.net/install.sh | bash
```

*(Direct GitHub mirror — identical script:)*

```bash
curl -fsSL https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.sh | bash
```

### Windows (native, PowerShell)

```powershell
irm https://mono.amqs.net/install.ps1 | iex
```

*(Direct GitHub mirror:)*

```powershell
irm https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.ps1 | iex
```

This installs `monoharness` and its `mono` alias into `~/.local/bin` (`%LOCALAPPDATA%\MonoHarness\bin` on Windows) and verifies release checksums (`SHA256SUMS.txt`) fail-closed automatically.

Then just run:

```bash
mono              # Opens the interactive terminal UI + first-time Setup Wizard
mono update       # Upgrade to the latest version anytime
```

---

## Getting Started

```bash
mono                                      # Launch the terminal UI (chat, setup wizard, settings, /souls, /marketplace)
mono update                               # Update to the latest GitHub Release (or --from-source)
mono update --check                       # Check if a newer release is available
mono serve                                # Run in the foreground for Telegram, WhatsApp, and plugins
mono service install                      # Install OS background service (systemd / OpenRC / Windows)
mono plugin list                          # See installed and available plugins
mono plugin install whatsapp              # Install official plugin (or --repo owner/repo for third-party)
mono pair whatsapp                        # Pair your WhatsApp account interactively
mono souls list                           # List/manage isolated souls (create, update, grant, delete)
mono delegations list                     # Inspect/submit/cancel cross-soul delegations
mono user-memory list                     # Inspect, record, or hard-forget shared user memory facts
mono log --explain <id>                   # See why the agent spoke, stayed silent, or blocked an action
mono replay                               # Replay past sessions offline with zero API calls
```

*(Every command works identically as `mono` or `monoharness`.)*

### Everyday commands inside chat

| What you want to do | In Terminal UI (`mono`) | In Telegram / WhatsApp (`mono serve`) |
|---|---|---|
| Configure settings, plugins, or RBAC | Just ask in chat, or `/settings` (`Ctrl+K`) | Just ask the agent in chat (owner) |
| Provider &amp; API key setup | `/setup` or `/provider` | Configured once in `monoharness.toml` &amp; `secrets.toml` |
| Switch AI model | `/model` | Ask in chat or `/model` (owner) |
| Adjust reasoning depth | `/effort` (interactive model-aware picker) | `/effort <level>` (owner) |
| See why the agent did something | `Ctrl+O` or `/log` | `mono log --explain <id>` |
| Switch chats | `/chats` or `Ctrl+B` | Automatic per DM / group room |
| Retry the last turn | `/retry` | `/retry` |
| Check token usage &amp; budget | `/usage` or `/status` | `/status` |

---

## Plugins & Adapters

MonoHarness keeps the core small and runs every channel and tool as an isolated plugin over an open JSON-RPC protocol:

- **Messaging Adapters:** Terminal CLI/TUI, Telegram (`mono-telegram`), WhatsApp (`mono-whatsapp`)
- **Capabilities & Tools:** Local Workspace (`mono-workspace`), Web Search (`mono-web-search`), MCP Bridge (`mono-mcp-bridge` — connect any Model Context Protocol server)
- **Install Official or Third-Party Plugins:** `mono plugin install <id>` for official releases, or `mono plugin install --repo owner/repo` for any third-party Waist-2 plugin (SHA-256 verified fail-closed)
- **Write your own in any language:** Official clean-room SDKs in **Rust**, **TypeScript**, and **Python** live in [`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk), validated by `mono conformance`

---

## For Engineers & Contributors

Want to dig into the internals or build from source?

- **[`docs.amqs.net`](https://docs.amqs.net)** — Official bilingual (EN/ID) User & Developer Documentation, C4 Architecture, Multi-Soul, Memory Deep Dive, 10-Crate Reference, File Atlas, plus AI-native [`/llms.txt`](https://docs.amqs.net/llms.txt) & `/mcp`
- **[`ARCHITECTURE.md`](ARCHITECTURE.md)** — Core invariants, four-layer design (`Bodies ↔ Gateway ↔ Valve ↔ Core`), and safety proofs
- **[`docs/README.md`](docs/README.md)** — In-repo technical contracts (Memory v4 & Working Memory, Multi-Soul & Privacy, Waist-2, Valve, Conformance, Lab Datasets, Eval Logs)
- **[`openspec/specs/INDEX.md`](openspec/specs/INDEX.md)** — Canonical behavior specifications (69 specs across 8 domains)

<details>
<summary><strong>Build from source &amp; workspace layout</strong></summary>

Requires Rust stable (Edition 2024):

```bash
git clone https://github.com/AMQStudio/MonoHarness.git
cd MonoHarness
source "$HOME/.cargo/env"

cargo build --release -p monoharness-cli
./target/release/monoharness

# Run tests & strict lint
cargo test -p monoharness-protocol -p monoharness-store -p monoharness-reason -p monoharness-core
cargo test -p monoharness-valve -p monoharness-gateway -p monoharness-tui -p monoharness-cli
cargo clippy --workspace --all-targets -- -D warnings
```

| Directory | Role |
|---|---|
| `crates/{protocol,core,store,reason,valve,gateway}` | Core runtime, SQLite/FTS5/HNSW store, model providers & `EmbeddingGemma 2`, Cedar Valve, Gateway |
| `crates/{tui,cli}` | Interactive Ratatui TUI and `mono` / `monoharness` CLI |
| `crates/{conformance,lab}` | Black-box conformance test suite and offline/live evaluation harness |
| `examples/cleanroom-body` | Minimal standalone Waist-2 external adapter proof |

</details>

---

## Brand Identity

The Continuum brand kit in [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) contains two official marks built on the same warm monochrome palette (`#111111` · `#41413E` · `#BBB8B0` · `#E7E5DD` · `#FAF9F6`):

| Mark | Preview | Purpose |
|---|---|---|
| **Harness** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg"><img alt="Harness logo" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" height="28"></picture> | Open-source autonomous agent runtime (`MonoHarness`) |
| **Mono** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-light.svg"><img alt="Mono logo" src="assets/Mono_Brand_Kit/02_Logo/PNG/mono-lockup-gradient-on-light.png" height="28"></picture> | The **Mono** personal AI companion product & ecosystem (*"Intelligence on your side"*) |

---

## Contributing

We have limited review capacity. Small, focused bug fixes are the most likely to be merged. Features require an approved discussion first.

- Read [`CONTRIBUTING.md`](CONTRIBUTING.md) before reporting a bug or opening a pull request.
- Report bugs in [Issues](https://github.com/AMQStudio/MonoHarness/issues).
- Put feature ideas in [Discussions](https://github.com/AMQStudio/MonoHarness/discussions).

---

## License

The source code and technical documentation in this repository are licensed under the **[Apache License, Version 2.0](LICENSE)** (`Copyright © 2026 Abdul Muqsith (AMQStudio)`).

The **Figtree** font files in [`assets/Mono_Brand_Kit/03_Font/Figtree/`](assets/Mono_Brand_Kit/03_Font/Figtree/) are licensed separately under the [SIL Open Font License 1.1](assets/Mono_Brand_Kit/03_Font/Figtree/OFL.txt).

## Trademarks and forks

In accordance with **Section 6 of the Apache License 2.0**, the open-source license applies **only to the source code**. It does not grant any rights to **Abdul Muqsith (AMQStudio)**'s trademarks, branding, or trade dress — including the **Mono**, **MonoHarness**, and **Harness** names, the **Continuum** symbol, wordmarks, lockups, and brand board under [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/).

If you fork, redistribute, or build on MonoHarness's source code:

- **Use your own branding.** Remove the brand kit assets and replace the Mono, MonoHarness, and Harness names, wordmarks, and logos in any public fork, redistributed build, website, package, or app listing.
- **Be explicitly clear that your project is unofficial.** Do not use our names, wordmarks, logos, or branding in a way that suggests official status, affiliation, or endorsement by Abdul Muqsith (AMQStudio).

Using our trademarks or brand assets in a way that implies official status or affiliation is trademark infringement. See [`TRADEMARK.md`](TRADEMARK.md) and [`assets/Mono_Brand_Kit/LICENSE.md`](assets/Mono_Brand_Kit/LICENSE.md) for the full branding policy.
