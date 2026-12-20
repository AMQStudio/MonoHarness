# Proposal

## Why

Owner decision: PDF Reader belongs in `Mono-Workspace`, not its own distribution; `body-cli` is retired separately (another worker) and is not extracted. Mono is unreleased — the merged distribution is clean, with no legacy `pdf-reader` plugin id, config file, state path, aliases, or shims.

## What Changes

- Consolidate `plugins/pdf-reader` code into staged `Mono-Workspace` (`plugin-workspace`): new modules `pdf_body` / `pdf_config` / `pdf_rag`, combined `WorkspacePdfBody` handler routing `pdf.*` capabilities to the PDF body and `workspace.*` to the workspace body under one identity (`plugin-workspace` / `cap:workspace`).
- Preserve capability ids (`pdf.index`, `pdf.search`, `pdf.read_page`, `pdf.list`, `pdf.delete`), audience/place-ownership checks, held-action/approval flow, and the `blob/get` attachment resolution with SHA-256 verification (access checks unchanged). PDF capabilities remain independently permissioned per capability id at the Gateway and independently toggleable via `pdf_enabled`.
- Canonical config only: `[pdf]` section + `pdf_enabled` in `workspace.toml`; PDF state (`pdf_rag_index.json`) in the workspace state dir. No `pdf-reader.toml`, no `pdf-reader` plugin id/preset, no migration code.
- The temporary standalone `Mono-PDFReader` staging tree is left untouched and superseded (not deleted, not committed as a distribution).
- Prove via local tests (merged handler tests incl. config, routing, disabled-PDF, place/audience refusals, blob-resolver index) once RAM pause lifts; no MonoHarness source/catalog cleanup in this change.

## Capabilities

### New Capabilities

- None.

### Modified Capabilities

- `standalone-plugin-repositories`: Workspace distribution now canonically includes PDF; standalone PDF distribution is superseded.

## Impact

- Staged `Mono-Workspace` only (plus this change's artifacts). MonoHarness `plugins/pdf-reader` and `plugins/workspace` untouched.
