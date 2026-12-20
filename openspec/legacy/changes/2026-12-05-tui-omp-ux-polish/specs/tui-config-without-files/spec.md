## MODIFIED Requirements

### Requirement: Automatic Live and Restart-Required Hints from Schema
In `/settings` and the TUI Command Palette, settings derived from `config.schema` with `ApplyMode::Live` SHALL render cleanly without repetitive `[Live]` row badges, while settings with `ApplyMode::RestartRequired` SHALL display an amber `[Restart]` badge on the row and a `[Restart required]` hint in the focused footer strip and Command Palette detail, matching Gateway's reload behavior.

#### Scenario: Focused row displays schema apply mode hint
- **WHEN** the user focuses `soul.language` (`apply_mode: Live`) and then focuses `runtime.action_timeout_ms` (`apply_mode: RestartRequired`) in `/settings`
- **THEN** `soul.language` renders cleanly without a `[Live]` badge on its row or footer, while `runtime.action_timeout_ms` displays a `[Restart]` badge on its row and `[Restart required]` in its focused footer strip derived directly from `config.schema`.
