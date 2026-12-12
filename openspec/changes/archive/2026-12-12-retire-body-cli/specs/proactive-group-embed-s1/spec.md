# proactive-group-embed-s1 Specification

## REMOVED Requirements

### Requirement: Live pre-queue EmbeddingGemma 2 enrichment in `monoagens chat`
**Reason**: Enrichment was specified against the retired `monoagens chat` submission loop. Pre-queue enrichment itself is a Gateway submission-path behavior used by the TUI and by `serve`-connected bodies, and is unchanged by this retirement.
**Migration**: Submit percepts through the TUI or a `serve`-connected body; the Gateway pre-queue service still applies `[embed]` enrichment.

### Requirement: Asynchronous OpenWait wakeup rendering in interactive chat
**Reason**: Asynchronous rendering of proactively emitted `chat.speak` actions while awaiting input is now owned by the TUI (see `interactive-tui`), not by the retired line-oriented chat loop.
**Migration**: Use `monoagens tui`; delayed proactive replies render through the TUI body.
