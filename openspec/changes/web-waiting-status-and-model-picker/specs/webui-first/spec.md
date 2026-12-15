# webui-first Delta Spec

## ADDED Requirements

### Requirement: Visible Waiting Status During a Turn

While an assistant turn is pending, the web chat SHALL show a clearly visible
process status: an animated loader (static dots under reduced motion) and a
headline naming the phase (thinking, searching, or the running tool) with
elapsed seconds. The phase SHALL be announced to assistive technology
without the ticking seconds.

#### Scenario: Waiting before the first token
- **WHEN** the user sends a message and no assistant text has arrived yet
- **THEN** the pending assistant message shows the loader animation and the
  "Thinking" headline with ticking elapsed seconds, and a screen reader
  announces the thinking phase once (without per-second updates)

#### Scenario: Live reasoning on the existing channel
- **WHEN** reasoning text streams in while the turn is running and the
  reader has not toggled the disclosure
- **THEN** the reasoning text is visible expanded during the turn and the
  disclosure collapses when the turn completes

#### Scenario: Reduced motion
- **WHEN** the user prefers reduced motion
- **THEN** the loader does not animate and the reasoning disclosure expand
  animation is disabled, while the ticking headline still updates

### Requirement: Sidebar Footer Hint Presentation

Short sidebar footer hints (keyboard shortcuts) SHALL render as compact
`kbd` chips. Long descriptive hints SHALL render as a readable tooltip
bubble in the UI font with bounded width, shown on hover and keyboard
focus, included in the button's accessible description, and not duplicated
by a native `title` tooltip.

#### Scenario: Long concierge hint
- **WHEN** the pointer hovers or keyboard focus lands on the concierge
  footer button
- **THEN** a readable tooltip bubble shows the hint text beside the button
  and the button's accessible name/description includes it, in both English
  and Indonesian wording that keeps the confirmation information

#### Scenario: Shortcut hint stays a chip
- **WHEN** a footer button carries the "Ctrl+K" hint
- **THEN** it still renders as the compact monospace shortcut chip and no
  tooltip bubble appears

### Requirement: Composer Picker Shows the Inherited Effective Model

The composer model picker SHALL label its empty inherit option with the
effective inherited model (the active soul's model, else `current.model`
of the current provider), including the brand mark for known model ids.
Loading providers SHALL NOT auto-select any model as an explicit override.

#### Scenario: Effective model known, nothing explicit chosen
- **WHEN** providers load with `current.model` set and the user has chosen
  no model
- **THEN** the picker shows that model's formatted name (with brand logo)
  instead of "Auto", and sending a message sends no model override

#### Scenario: Explicit choice wins
- **WHEN** the user explicitly picks a model in the picker
- **THEN** that model is the selected value and is sent as the override on
  the next message
