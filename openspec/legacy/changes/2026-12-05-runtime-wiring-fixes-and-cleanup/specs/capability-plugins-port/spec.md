# Spec Delta: `capability-plugins-port`

## REMOVED Requirements

### Requirement: Speech Mode Tuning Capability Plugin (`plugin-soul-tuning`)
**Reason**: `plugin-soul-tuning` persisted mode names and `talkativeness_offset` values to disk, but no runtime component in `core`, `gateway`, `reason`, or `valve` ever read its state or applied its tuning offset. Keeping an unwired plugin in the production plugin roster and CLI/TUI presets adds ~1,380 LOC of dead surface area and misleads operators into believing mode switches alter agent behavior.
**Migration**: Remove `[plugins.soul-tuning]` entries from `monoagens.toml` if present. Future speech-style or talkativeness tuning will be designed directly against an active Core/Gateway consumer when needed.
