# Spec Delta

## ADDED Requirements

### Requirement: Gateway Serve and TUI Wire Attachment Custody (`blob/put` and `blob/get`)
`monoagens serve` and the interactive TUI runtime SHALL initialize `AttachmentStore` under `<data_dir>/attachments` and wire `GatewayAttachmentBridge` into `GatewaySeams.attachments` so messaging adapters can upload and retrieve attachments over Waist-2 `blob/put` and `blob/get`.

#### Scenario: Adapter uploads a 440 KB PDF via `blob/put` on `monoagens serve`
- **WHEN** a connected messaging adapter invokes Waist-2 `blob/put` with a PDF exceeding the 256 KiB inline limit
- **THEN** Gateway stages the blob with SHA-256 verification and returns a valid `blob_ref` instead of rejecting with `"blob/put capability is not wired"`

### Requirement: PDF Reader Resolves `blob_ref` Handles and Workspace Returns Sandbox Paths
`plugin-pdf-reader` (`pdf.index`) SHALL accept `"blob_ref"` and fetch bytes via Waist-2 `blob/get` alongside `"path"` and `"bytes_base64"`. `plugin-workspace` SHALL return `"abs_path"` from `workspace.write` and `"cwd"` from `workspace.run` so generated sandbox files can be handed to `chat.send_media`.

#### Scenario: `pdf.index` indexes a `blob_ref` uploaded by an adapter
- **WHEN** `pdf.index` is invoked with `{"blob_ref":"blob://...","title":"paper.pdf"}`
- **THEN** `plugin-pdf-reader` fetches and verifies the PDF bytes via `blob/get` and returns indexed metadata cleanly

#### Scenario: `workspace.run` and `workspace.write` return sandbox path metadata
- **WHEN** `workspace.write` creates a file or `workspace.run` runs a command inside an actor's sandbox
- **THEN** the tool result includes `abs_path` (for `workspace.write`) and `cwd` (for `workspace.run`) pointing inside that actor's sandbox directory
