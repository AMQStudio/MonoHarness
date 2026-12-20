# MonoHarness Documentation

> **Official Documentation Portal:** **[`https://docs.amqs.net`](https://docs.amqs.net)** (Bilingual English & Indonesian — User Guide, C4 Architecture, Multi-Soul, Memory & Active Inference Deep Dive, 10-Crate Reference, and Complete File Atlas).
>
> **AI Coding Agent Endpoints:** [`https://docs.amqs.net/llms.txt`](https://docs.amqs.net/llms.txt) · `/docs/<path>.md` · `/mcp` · `/manifest.json` · `/architecture.json` · `/file-map.json`.

This in-repo `docs/` directory holds only the **normative technical contracts** and **live evaluation logs** kept alongside source code.

---

## Core Technical Docs

| Document | Scope |
|---|---|
| [`install.md`](install.md) | Installing from release or source, WebUI asset discovery, first-run `models.toml` initialization, and owner boot link registration. |
| [`memory-architecture.md`](memory-architecture.md) | Hybrid memory recall (bounded Petrov recency + cosine + BM25 RRF, `[YYYY-MM-DD] actor: text`, gated vector fade, `memory.recall`), event-sourced `[WORKING_MEMORY]`, capability-triggered `[CAPABILITY_DISCIPLINE]`, and lossless technical sleep compaction. |
| [`multi-soul.md`](multi-soul.md) | Multi-soul single-process isolation, per-soul differing model pins & `config.apply` refresh, full per-soul config/RBAC/Valve/plugins, complete `hard_forget` across all souls + `UserMemoryStore`, Admin Socket parity, TUI `/marketplace`, and CLI `souls` / `delegations` / `user-memory`. |
| [`waist2.md`](waist2.md) | Waist-2 (`monoharness.body.v1`) JSON-RPC 2.0 NDJSON protocol, 12 methods, dynamic place ownership, attachments (`<= 256 KiB` inline + `blob/put\|get`), error codes, and Rust/TS/Python SDK examples. |
| [`plugin-catalog.md`](plugin-catalog.md) | External `schema_version: 2` plugin catalog configured via `plugin_catalog_url` (with [`catalog.example.json`](catalog.example.json)), generic `owner/repo` installs, and cache fallback. |
| [`messaging-bodies.md`](messaging-bodies.md) | Practical integration guide for WhatsApp, Telegram, and external chat bridges (`PlaceId`/`ActorId` conventions, `VisibleScope` audience rules, dynamic place routing, UX hygiene, `monoharness.toml`, and `monoharness serve`). |
| [`valve.md`](valve.md) | Cedar + `cedar-policy-symcc` (`cvc5`) policy Valve, Absolute Lines 1 & 2, Four Doors & First-and-Last ordering, `R_0..R_3` `PendingApproval`, `H_act`, taint quarantine, and DST quiet hours. |
| [`model-registry.md`](model-registry.md) | Single `models.toml` provider/model registry: provider behavior flags, immutable model aliases with ordered routes, `models.lock` identity guard (`monoharness registry check`), validation codes, and no-rewrite 400/422 policy. |
| [`conformance.md`](conformance.md) | Black-box `monoharness-conformance` runner (`B-MUST/SHOULD/MAY`, `C-MUST/SHOULD/MAY`), `CompatibilityReport` schema, negative fixtures, and clean-room adapter proof (`181` LOC). |
| [`lab-datasets.md`](lab-datasets.md) | Provenance-pinned, license-gated external dataset workflow (`datasets init/list/pin/fetch/verify`), `--live` cost preflight, and report generation. |

---

## Live Evaluation & Conversation Logs (`eval-logs/`)

| Log | Summary |
|---|---|
| [`eval-logs/contoh-percakapan-monoharness.md`](eval-logs/contoh-percakapan-monoharness.md) | Reference behavioral illustrations (DM vs group isolation, split-bubble waiting, self-correction, multi-bot anti-ping-pong, HITL approval, `hard_forget`). |
| [`eval-logs/hasil-percakapan-live-v3.md`](eval-logs/hasil-percakapan-live-v3.md) | V3 live `smoke-id` (`3/3 PASS`), `monoharness chat` + `replay --mode pinned` (`5/5`), and R1 baseline 4-domain pilot transcripts. |
| [`eval-logs/hasil-percakapan-live-v3-after.md`](eval-logs/hasil-percakapan-live-v3-after.md) | V3 R2 4-domain live re-evaluation after `lab-live-eval-hygiene` (`0` failed items, `EmbeddingGemma 2` active on CUDA). |
| [`eval-logs/hasil-percakapan-live-v3-chrono.md`](eval-logs/hasil-percakapan-live-v3-chrono.md) | V3 R3 4-domain progression after `context-chronological-recall-and-hygiene` + `all-roberta-large-v1` (`fantom` `17/24`, `Answerability[Binary]` `6/6`). |

---

## Documentation Conventions

- **Metadata Header Block**: Evaluation and conversation logs in `eval-logs/` start with a title and standardized metadata table containing `Tanggal`, `Versi Otak`, `Model & Embedder`, `Lingkup`, and `Status`.
- **Links**: Link only to other pages in `docs/` (relative links), or to outside websites. Name code by crate and module (e.g. `recall::engine` in `monoharness-core`) or by command, never by file path or line number.
- **Language Split**: Technical contracts, protocol references, and integration guides under `docs/*.md` are written in English; live evaluation and conversation logs under `docs/eval-logs/*.md` may be written in Indonesian or English (with translations alongside raw transcripts where helpful).
