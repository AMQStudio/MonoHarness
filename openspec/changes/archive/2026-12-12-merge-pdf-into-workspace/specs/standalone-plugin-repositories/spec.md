# standalone-plugin-repositories

## Purpose

The canonical Workspace distribution includes PDF reading/indexing under the single `workspace` plugin identity and `workspace.toml` config.

## ADDED Requirements

### Requirement: Merged Workspace Serves PDF Capabilities Under One Identity

Staged `Mono-Workspace` SHALL serve `pdf.index`, `pdf.search`, `pdf.read_page`, `pdf.list`, and `pdf.delete` from the same `plugin-workspace` binary and `cap:workspace` place as `workspace.*`, discoverable together in one sorted `body/discover`, with `[pdf]`/`pdf_enabled` in `workspace.toml` as the only PDF configuration and `pdf_rag_index.json` in the workspace state directory.

#### Scenario: PDF capability executes through the combined body
- **WHEN** `pdf.index` (bytes or blob_ref) then `pdf.search` are executed against the combined body at `cap:workspace` with a valid audience
- **THEN** indexing stores chunks in the workspace state dir and search returns page-cited hits

#### Scenario: PDF can be disabled without affecting workspace files
- **WHEN** `pdf_enabled = false` in `workspace.toml`
- **THEN** discover omits `pdf.*` capabilities, `pdf.*` execution yields unknown-capability, and `workspace.*` still executes

### Requirement: PDF Access Checks Are Preserved in the Merge

Merged PDF execution SHALL keep the standalone body's audience requirement, place-ownership refusal, held-action approval flow, and `blob/get` SHA-256 verification for attachment inputs.

#### Scenario: Wrong place and empty audience are refused
- **WHEN** a `pdf.search` action targets a place other than `cap:workspace` or carries an empty audience
- **THEN** it is refused (place) or typed-errored (audience) exactly as the standalone PDF body behaved
