## ADDED Requirements

### Requirement: Finished work collapses to one plain line
A finished turn SHALL show its work as muted summary lines built from action kinds, counts and duration. Opening a line SHALL list one sentence per step, and opening a step SHALL show its raw input and output. Capability ids, symbols as counters and repeated "Completed" labels MUST NOT appear.

#### Scenario: A step failed but the answer succeeded
- **WHEN** a command exits with a non-zero code and the model then completes the task
- **THEN** the summary adds that one step didn't work in muted text, the opened list marks that step, and its raw output shows only after the step is opened

#### Scenario: Plugin without activity text
- **WHEN** a plugin capability declares only its `kind` and `label`
- **THEN** the step uses the generic sentence for that kind in the interface language and never the capability id

### Requirement: Failures name the cause and the next step
A failed turn SHALL keep finished text and steps, state the cause in plain language and offer one main action that addresses it. Technical details SHALL stay closed until asked for.

#### Scenario: Provider stops answering after work was done
- **WHEN** the provider connection drops after two completed steps
- **THEN** the steps stay visible, the card says the provider stopped answering and that the work so far is saved, and Continue resumes from that point

#### Scenario: Key rejected
- **WHEN** the provider answers that the key is invalid
- **THEN** the card names the provider and its main action opens the key field for that provider

### Requirement: Stopping is a normal ending
Stopping a turn SHALL end it without error styling, keep its text and steps after reload, and state whether anything had been changed.

#### Scenario: Stop before any change
- **WHEN** the user presses Stop while the model is working and no write or exec step has run
- **THEN** the turn says the user stopped it and nothing was changed, offers Continue, and shows the same after a reload

### Requirement: Replies stream for every model
The server SHALL request streaming for each reply that a client is watching whenever the provider supports it, regardless of whether the model is marked as reasoning.

#### Scenario: Model without reasoning support
- **WHEN** a watched reply uses a model with no declared reasoning support
- **THEN** text appears in the page before the provider has finished the reply

## MODIFIED Requirements

### Requirement: Cross-chat Global Pending Approval Banner and keyed-BLAKE3 OOB signing
`GET /api/approvals` SHALL list pending approvals across all assistants. The chat list SHALL show every conversation with an open request under "Waiting for you", and the request itself SHALL appear joined to the composer of its conversation. `POST /api/approvals/{id}/resolve` SHALL accept `{ approved }`, sign via `sign_approval_resolution` (`load_approval_secrets` + `resolve_approval_mac_key`), and pass `out_of_band_channel: true`.

#### Scenario: Background soul approval resolves out-of-band from another chat
- **WHEN** another assistant holds an action while the owner views a different chat
- **THEN** that conversation appears under "Waiting for you", opening it shows the request, and resolving it sends a keyed-BLAKE3 signed `approval/resolve`

### Requirement: Mono Continuum Thinking UI, non-JSON/abort safety, and ephemeral artifact fallback
While a turn works, the WebUI SHALL show the Mono symbol with a transform and opacity animation beside the status line, and no other loader. `PluginIcon` SHALL use CSS `maskImage` (`bg-current`), and `request()` SHALL handle non-JSON errors.

#### Scenario: Continuum Thinking UI, dark-mode plugin icons, abort safety, and ephemeral artifact preview
- **WHEN** a turn is working, a plugin icon renders in dark mode, or a stream is aborted
- **THEN** one animated symbol shows, the icon follows the text colour, and the aborted stream leaves the turn in its stopped state

### Requirement: Visible Waiting Status During a Turn
While a turn is active, the WebUI SHALL show exactly one status line that names the current activity with elapsed seconds. The activity SHALL be announced to assistive technology without the seconds.

#### Scenario: Waiting before the first token
- **WHEN** the user sends a message and nothing has arrived yet
- **THEN** within one second one line shows the animated symbol, "Thinking" and the elapsed seconds, and a screen reader announces it once

#### Scenario: Live reasoning on the existing channel
- **WHEN** reasoning text streams in
- **THEN** the status line stays a single line, and opening it shows the reasoning as it arrives

#### Scenario: Reduced motion
- **WHEN** the user prefers reduced motion
- **THEN** the symbol is still, and the text and seconds still update

### Requirement: Reasoning ditampilkan per putaran
WebUI SHALL menampilkan reasoning sebagai satu langkah per putaran model di dalam daftar langkah turn, dengan durasi putarannya sendiri, dan tertutup secara default.

#### Scenario: Reasoning setelah tool call
- **WHEN** model berpikir, memanggil tool, lalu berpikir lagi
- **THEN** daftar langkah memuat dua langkah reasoning terpisah di sekitar langkah tool, masing-masing dengan durasinya sendiri
