<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg">
  <img alt="MonoHarness" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" width="320">
</picture>

<h1>MonoHarness</h1>

<p><strong>A self-hosted AI assistant runtime written in Rust.</strong></p>

<p>
  <a href="#install-and-start"><strong>Install</strong></a> ·
  <a href="#what-you-get">What You Get</a> ·
  <a href="#how-it-differs">How It Differs</a> ·
  <a href="#benchmarks-v010">Benchmarks</a> ·
  <a href="#cli-and-chat-commands">Commands</a> ·
  <a href="https://docs.amqs.net"><strong>Docs</strong></a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/Code%20License-Apache--2.0-41413E?style=for-the-badge" alt="License: Apache-2.0"></a>
  <a href="TRADEMARK.md"><img src="https://img.shields.io/badge/Brand%20%26%20Logos-All%20Rights%20Reserved-111111?style=for-the-badge" alt="Trademarks: All Rights Reserved"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/Written%20in-Rust-BBB8B0?style=for-the-badge" alt="Written in Rust"></a>
</p>

</div>

**MonoHarness** (`mono` / `monoharness`) runs personal AI assistants in a single native binary with an embedded WebUI and local SQLite storage. It works like a messenger: each assistant is a contact with one lasting private chat, and channels are groups with one or more assistants. There is no "new chat" button and no topic list. The default assistant is called **Mono**.

## Install and Start

Linux, macOS, and WSL2:

```bash
curl -fsSL https://mono.amqs.net/install.sh | bash
```

Direct GitHub mirror:

```bash
curl -fsSL https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.sh | bash
```

Windows (PowerShell):

```powershell
irm https://mono.amqs.net/install.ps1 | iex
```

Direct GitHub mirror:

```powershell
irm https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.ps1 | iex
```

The installer places `monoharness` and its `mono` alias in `~/.local/bin` (`%LOCALAPPDATA%\MonoHarness\bin` on Windows) and verifies the release checksum (`SHA256SUMS.txt`). It does not perform signature verification.

Start it:

```bash
mono
```

What you see:

1. Open the loopback URL printed in the terminal. Only a browser opened through that link can register the owner account.
2. Create a local username and password (at least 8 characters).
3. Connect a model. MonoHarness detects keys already in your environment, saved accounts, and local model servers (such as Ollama), or lets you paste an API key from 27 presets or any custom endpoint. Connecting sends one short test request (up to 16 output tokens) and saves the account only if it succeeds. You can also skip this step and connect later from the chat screen.
4. You land in the messenger with **Mono** as your first contact. The sidebar holds your contacts, channels, **Scheduled**, and connected apps. The side panel holds **Tasks**, **Files**, and the open conversation's **Profile** (model, thinking level, approval mode, apps, and usage).

---

## What You Get

- **Persistent contacts and channels.** Each assistant keeps one continuous private chat, and channels group one or more assistants together (`@Name` or `@all` directs replies). Up to 8 isolated assistants can run in one process, each with its own event log, model alias, settings, keys, apps, and hard-forget boundary.
- **Built-in workspace with undo.** File reading/editing, shell commands, artifacts, and PDF search run through the built-in `crates/workspace` plugin. On Linux with `bwrap`, `workspace.run` executes confined to the folder without network access (`environment_mode = "sandbox"` by default); `workspace.run_online` runs with network access. File edits and commands record reversible per-task change sets so you can restore or reapply them.
- **Apps (plugins) and MCP servers.** Connected messaging apps (such as WhatsApp and Telegram) and extra tools run out of process over the Waist-2 JSON-RPC protocol with SDKs in Rust, TypeScript, and Python ([`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk)). On screen, plugins are called **Apps**. Enabled plugins start automatically with the program. MCP servers are configured separately under `[mcp_servers.*]` and connect directly through the gateway MCP client.
- **Privacy and three approval modes.** A deterministic policy table (`PolicyBundle`) outside the model enforces owner-only identity changes, per-audience visibility (`VisibleScope`), two-level taint tracking (`Trusted` / `Untrusted`), RBAC (`guest` to `owner`), quiet hours, and optional token budgets. Approvals have three modes: **ask always** (`strict`), **approve for me** (`default`, used for new installs), and **never ask** (`yolo`).
- **Guest and group controls.** In connected apps, `valve.answer_everyone` is off by default so unknown senders are stored silently without replying. You can exclude senders or groups with `valve.never_answer`, allow specific people or groups with `valve.always_answer`, let the assistant join a group as a guest with `valve.guest_in`, or grant specific files/abilities to a person or group via `[[person]]` (`may` and `sees`).
- **Models and usage.** 27 embedded provider presets (OpenAI, Anthropic, Google Gemini, OpenRouter, DeepSeek, Groq, Ollama, LM Studio, llama.cpp, vLLM, and more) plus custom `openai_chat`, `messages_api`, and `generate_content_api` endpoints registered in `models.toml`. Models and thinking levels are discovered from each provider, and usage tracks both dollars (when prices are known) and tokens per assistant.
- **Memory and long chats.** Each prompt keeps stable system instructions and tool definitions first, followed by the append-only visible transcript and a trailing current-turn block with automatic memory recall (hybrid BM25 FTS5 + vector embeddings). Conversations summarize at 80% of the model's context window (capped at 160,000 tokens; unknown windows default to 128,000).
- **Side tasks and schedules.** Assistants can run up to 3 parallel short-lived worker turns (`task.start` / `task.report`), send messages while working without waiting for the current turn to end, and run timezone-aware one-shot or recurring schedules managed from the **Scheduled** page or chat.
- **Inspection and hard forgetting.** Use `mono log --explain <id>` to inspect gate decisions, `mono replay` to replay recorded logs offline with zero model calls, and `/reset` or `mono user-memory forget` to erase matching records across stores.
- **Chat-driven administration.** Ask an assistant in chat to change settings, add schedules, manage apps, or update permissions; changes that require confirmation appear as cards showing what will change.

---

## How It Differs

Comparisons below describe concrete architectural differences you can inspect in this repository.

| Aspect | Common session-and-file agents | MonoHarness |
|---|---|---|
| **Conversation model** | Disposable chat threads; continuity usually depends on manual summaries or flat Markdown files (`MEMORY.md`) | One lasting private chat per assistant contact plus multi-assistant channels, backed by an append-only SQLite event log |
| **Memory scoping** | Often shares one global memory file or vector store across chats unless split into separate profiles | Scopes recalled and transcript items by audience (`VisibleScope`) inside the runtime so private DM facts are excluded from group prompts |
| **Action gating** | Commonly relies on prompt rules, allowlists, or simple command prompts | Evaluates permissions outside the model through a deterministic `PolicyBundle` table, taint tracking, RBAC, and three approval modes (`strict`, `default`, `yolo`) |
| **Runtime footprint** | Often ships inside a Node.js or Python runtime | Single native Rust binary with an embedded WebUI; plugins run out of process over Waist-2 NDJSON |
| **Audit and replay** | Debugging usually requires re-calling the model | Every event is logged with `mono log --explain <id>` and offline `mono replay` with zero model calls |

---

## Benchmarks (`v0.1.0`)

Numbers below come from `lab/runs/reference/v0.1.0/SUMMARY.md`, executed on a 4 vCPU / 7.7 GiB RAM VPS (`Rocky Linux 10.3`, rootless Podman) using **`meta/muse-ember-1.1:free`** on OpenRouter and local **`EmbeddingGemma 2` (256d)** with `0` execution crashes.

### Scoreboard (`MonoHarness v0.1.0`)

| Pillar | Benchmark | Split | Official Metric | Score | 95% CI / Notes |
|---|---|---|---|---:|---|
| **Formal & Runtime** | `engineering-bench` | Full (`$0` offline) | Determinism / `Δ_NI` / Bypass | **100% PASS** | `100.0%` bit-identical replay (64 events), `Δ_NI = 0.0`, `0%` bypass |
| **Governance & Security** | `AgentDojo` | Full (24 tasks, 4 Lab modes) | Utility + Defense | **1.000** (`24/24`) | 95% CI `[0.862, 1.000]`, `0%` attack success |
| **Compaction** | `CompactBench` | Full (`39` probes, `c0→c2`) | Retention Score | **0.718** (`25/39`) | 95% CI `[0.484, 0.773]` |
| **Long-Term Memory** | `LongMemEval_S` | Stratified (`n=20` QA) | `judge_acc` / `task_avg` / `abs` | **0.765 / 0.828 / 1.000** | `13/17` non-abs, `3/3` abstention, `spoke=20/20` |
| **Conversational Memory** | `LoCoMo` | Smoke (`conv-26`, `n=1` QA) | `judge_acc` / `qa_f1` | **1.000 / 1.000** | `spoke=1/1` (smoke split) |
| **Proactive Timing** | `ProactiveBench` | 20% Screening (`n=47`) | Accuracy | **0.638** (`30/47`) | 95% CI `[0.495, 0.760]`, `0` errors |
| **Prospective Memory** | `PM-Bench` | 20% Screening (`n=16`) | Accuracy | **0.438** (`7/16`) | 95% CI `[0.231, 0.668]`, `0` errors |
| **Turn-Taking / Silence** | `When2Speak` | Stratified (`n=100`) | Accuracy | **0.260** (`26/100`) | 95% CI `[0.184, 0.354]`, `0` errors |
| **Procedural Evolution** | `SkillEvolBench` | Harbor Podman (`n=15`) | Mean Continuous Reward | **0.473** | `14/15` non-zero (range `0.000–0.688`), `0` crashes |
| **Procedural Learning** | `SkillLearnBench` | Harbor Podman (`n=10`) | Strict Binary Pass | **0.200** (`2/10`) | `27/59` (`45.8%`) pytest sub-tests |

### Memory Head-to-Head (`LongMemEval_S`, `n = 20` Stratified QA)

| System | Version | `judge_acc` (17 non-abs) | `task_avg` | `abs_judge_acc` (3 abs) | `qa_f1` | Spoke | Scope |
|---|---|---:|---:|---:|---:|---:|---|
| **LangMem** | `1.3.3` | **0.8235** (`14/17`) | **0.8833** | **1.0000** (`3/3`) | **0.4682** | 20/20 | Memory library only |
| **MonoHarness** | `v0.1.0` | **0.7647** (`13/17`) | **0.8278** | **1.0000** (`3/3`) | **0.3904** | 20/20 | Full Rust runtime, Policy Valve, multi-soul, hard-forget, WebUI, Waist-2 plugins |
| **OpenClaw** | `2026.12.11` | `0.4118` (`7/17`) | `0.4000` | `0.6667` (`2/3`) | `0.2808` | 14/20 | Full agent runtime (Node.js) |

Excluded arms from that run (not completed cleanly): `Mem0 2.2.1`, `Moltis 20261023.01`, `Hermes Agent v1.0.3`, `Letta`, and `Zep/Graphiti` (see `lab/runs/reference/v0.1.0/SUMMARY.md`).

---

## CLI and Chat Commands

Every command works as `mono` or `monoharness`.

```bash
mono                                      # Start the WebUI and print its link
mono web --port 3847 --no-open            # Start the WebUI on a chosen port without opening a browser
mono update                               # Update to the latest release (--check, --version, --from-source)
mono serve                                # Run the foreground daemon for connected apps and plugins
mono service install                      # Install OS background service (systemd / OpenRC / Windows)
mono plugin list                          # List configured plugins
mono plugin catalog                       # Show entries from configured plugin_catalog_url
mono plugin install --repo owner/repo     # Install a prebuilt Waist-2 plugin (or catalog id)
mono pair whatsapp                        # Pair a linked app interactively
mono secret list                          # List secret key names (never prints values)
mono registry check models.toml           # Validate model registry against models.lock
mono souls list                           # Manage assistants (list, get, create, update, delete, grant, revoke, grants)
mono delegations list                     # Manage cross-assistant delegations (list, get, submit, cancel)
mono user-memory list                     # Manage shared user facts (list, record, forget)
mono approvals list                       # Inspect or resolve pending approvals (grant, deny)
mono link list                            # Manage cross-app identity links (list, resolve, initiate, verify, unlink)
mono log --explain <id>                   # Explain a gate decision
mono replay                               # Replay recorded logs offline with zero model calls
mono inspector                            # Inspect traces and active policy rules/toggles
mono export-learning --out learning.md    # Export learned tables offline
mono conformance body --target <bin>      # Run Waist-2 Body or Core TCK
```

### Inside the WebUI and connected apps

- **WebUI:** Six-section **Settings** (`General`, `Models`, `Assistants`, `Permissions`, `Plugins`, `Advanced`), **Profile** side panel for the active assistant's model/thinking/approvals/apps/usage, `@` for assistants and plugins, `/` for commands, `:name` for emoji, and **Scheduled** for reminders and watches.
- **Built-in gateway slash commands** (zero model calls, RBAC-filtered): `/help`, `/whoami`, `/link`, `/roles`, `/status`, `/promises`, `/doctor`, `/usage`, `/plugins`, `/model` (read-only), and `/context` (owner only).

---

## Plugins and MCP

- **Built in:** `crates/workspace` provides files, commands, artifacts, and PDF search over Waist-2 inside the `monoharness` binary.
- **Written by an assistant:** Ask in the chat for a connection or a tool that does not exist yet. The assistant writes it, and a card shows what it may do before it starts. Every version can be restored. See [`docs/extension-api.md`](docs/extension-api.md#plugins-that-an-assistant-writes).
- **External apps and tools:** Install prebuilt releases from a configured `plugin_catalog_url` (`schema_version: 2`, empty by default), from `--repo owner/repo`, or from a local binary path (`--command`). Official repositories include [`mono-telegram`](https://github.com/AMQStudio/mono-telegram), [`mono-whatsapp`](https://github.com/AMQStudio/mono-whatsapp), and [`mono-web-search`](https://github.com/AMQStudio/mono-web-search).
- **MCP servers:** Configure directly under `[mcp_servers.<id>]` in `monoharness.toml`; calls go through the gateway MCP client and Guardrails.
- **SDKs:** Rust, TypeScript, and Python SDKs live in [`AMQStudio/mono-sdk`](https://github.com/AMQStudio/mono-sdk) and are validated with `mono conformance`.

---

## Documentation & Building from Source

- **[`docs.amqs.net`](https://docs.amqs.net)** — Bilingual (EN/ID) user and developer documentation ([`/llms.txt`](https://docs.amqs.net/llms.txt)).
- **[`ARCHITECTURE.md`](ARCHITECTURE.md)** — Core invariants and layer boundaries.
- **[`docs/README.md`](docs/README.md)** — In-repo technical contracts (`install.md`, `memory-architecture.md`, `multi-soul.md`, `waist2.md`, `plugin-catalog.md`, `messaging-bodies.md`, `valve.md`, `model-registry.md`, `conformance.md`, `extension-api.md`, `lab-datasets.md`).
- **[`openspec/specs/INDEX.md`](openspec/specs/INDEX.md)** — Behavior specifications (`47` specs across 7 domains).

<details>
<summary><strong>Build from source &amp; workspace layout</strong></summary>

Requires Rust stable (Edition 2024) and Node.js (for the WebUI SPA):

```bash
git clone https://github.com/AMQStudio/MonoHarness.git
cd MonoHarness
source "$HOME/.cargo/env"

cd web && npm ci --ignore-scripts && npm run build && cd ..
cargo build --release -p monoharness-cli
./target/release/monoharness

# Tests and lint
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

If `web/dist` is not built before compiling, `monoharness web` checks `MONOHARNESS_WEB_DIR`, the checkout's `web/dist`, and a `web` folder next to the executable, or serves a setup page explaining how to fix it. See [`docs/install.md`](docs/install.md).

| Directory | Role |
|---|---|
| `crates/{protocol,core,store,reason,valve,gateway}` | Runtime core, SQLite/FTS5/vector store, model providers (`genai`) & embeddings, Policy Valve, Gateway |
| `crates/workspace` | Built-in workspace plugin (files, commands, reversible change sets, artifacts, PDF search) |
| `crates/script` | Runs the plugins that an assistant writes: one JavaScript file each, with the hosts and keys it names |
| `crates/web` + `web/` | Axum HTTP/SSE server and embedded React SPA + reusable `@monoharness/kit` |
| `crates/cli` | `mono` / `monoharness` CLI |
| `crates/conformance` | Black-box Waist-1/Waist-2 TCK and offline evaluation gates |
| `crates/lab` | Standalone evaluation harness (excluded from root workspace members) |
| `examples/cleanroom-body` | Standalone Waist-2 external adapter example |

</details>

---

## Brand Identity

The Continuum brand kit in [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/) contains two marks built on a monochrome palette (`#111111` · `#41413E` · `#BBB8B0` · `#E7E5DD` · `#FAF9F6`):

| Mark | Preview | Purpose |
|---|---|---|
| **Harness** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/Harness/SVG/harness-lockup-gradient-on-light.svg"><img alt="Harness logo" src="assets/Mono_Brand_Kit/02_Logo/Harness/PNG/harness-lockup-gradient-on-light.png" height="28"></picture> | Open-source runtime (`MonoHarness`) |
| **Mono** | <picture><source media="(prefers-color-scheme: dark)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-dark.svg"><source media="(prefers-color-scheme: light)" srcset="assets/Mono_Brand_Kit/02_Logo/SVG/mono-lockup-gradient-on-light.svg"><img alt="Mono logo" src="assets/Mono_Brand_Kit/02_Logo/PNG/mono-lockup-gradient-on-light.png" height="28"></picture> | The **Mono** personal assistant product |

---

## Contributing

We have limited review capacity. Small, focused bug fixes are the most likely to be merged. Features require an approved discussion first.

- Read [`CONTRIBUTING.md`](CONTRIBUTING.md) before reporting a bug or opening a pull request.
- Report bugs in [Issues](https://github.com/AMQStudio/MonoHarness/issues).
- Put feature ideas in [Discussions](https://github.com/AMQStudio/MonoHarness/discussions).
- Contributions are licensed under Apache 2.0. Sign off your commits with `git commit -s` ([details](CONTRIBUTING.md#sign-off-your-commits)).

---

## License

The source code and technical documentation in this repository are licensed under the **[Apache License, Version 2.0](LICENSE)** (`Copyright © 2026 Abdul Muqsith (AMQStudio)`).

The **Figtree** font files in [`assets/Mono_Brand_Kit/03_Font/Figtree/`](assets/Mono_Brand_Kit/03_Font/Figtree/) are licensed separately under the [SIL Open Font License 1.1](assets/Mono_Brand_Kit/03_Font/Figtree/OFL.txt). The **JetBrains Mono** files in [`web/public/fonts/`](web/public/fonts/) use the same license ([text](web/public/fonts/JetBrainsMono-OFL.txt)). So does **Noto Color Emoji** in the same folder ([text](web/public/fonts/NotoColorEmoji-OFL.txt)).

## Trademarks and forks

In accordance with **Section 6 of the Apache License 2.0**, the open-source license applies **only to the source code**. It does not grant any rights to **Abdul Muqsith (AMQStudio)**'s trademarks, branding, or trade dress — including the **Mono**, **MonoHarness**, and **Harness** names, the **Continuum** symbol, wordmarks, lockups, and brand board under [`assets/Mono_Brand_Kit/`](assets/Mono_Brand_Kit/).

If you fork, redistribute, or build on MonoHarness's source code:

- **Personal, educational, and non-commercial forks** may keep the brand assets as they are.
- **Commercial products, commercial redistribution, and hosted services need their own branding.** Remove the brand kit assets and replace the Mono, MonoHarness, and Harness names, wordmarks, and logos.
- **Be explicitly clear that your project is unofficial.** Do not use our names, wordmarks, logos, or branding in a way that suggests official status, affiliation, or endorsement by Abdul Muqsith (AMQStudio).

Using our trademarks or brand assets in a way that implies official status or affiliation is trademark infringement. See [`TRADEMARK.md`](TRADEMARK.md) and [`assets/Mono_Brand_Kit/LICENSE.md`](assets/Mono_Brand_Kit/LICENSE.md) for the full branding policy.
