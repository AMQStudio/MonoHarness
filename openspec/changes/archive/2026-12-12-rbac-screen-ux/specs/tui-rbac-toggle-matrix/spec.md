# Spec Delta

## ADDED Requirements

### Requirement: Filled Matrix Pane With Honest Severity and Plain Summary
Selecting a role SHALL immediately list its capabilities grouped by domain with subheaders (custom patterns last), each row showing allow/deny state; no state SHALL render a blank matrix. Neutral INFO/help text SHALL use muted styling (red only for refusals, amber for holds). A plain-language sentence SHALL summarize the selected role under the pane header.

#### Scenario: Matrix is filled at open and wraps at narrow width
- **WHEN** the user opens RBAC at 120x30 and at 80x24 and selects `guest`
- **THEN** both renders show capability rows for `guest` grouped by domain, the INFO/contextual line is not red when nothing is selected, and no matrix row exceeds the panel width.

#### Scenario: Stacked layout below 80 columns
- **WHEN** the terminal is narrower than 80 columns
- **THEN** the roles/domains rail stacks above the matrix instead of side-by-side, and matrix text is not clipped at the right edge.

### Requirement: Action Row Clarity and Focus Cycle
Footer chips SHALL carry visible shortcut labels with existing keys preserved, and Tab SHALL cycle Rail -> Matrix -> Actions with a visible focus indicator (Esc closes from anywhere). Delete-role danger styling SHALL apply only when the action is enabled.

#### Scenario: Keyboard-only chip activation
- **WHEN** the user presses Tab to the Actions stage, moves to a chip, and presses Enter
- **THEN** the same action fires as clicking that chip, and Tab again returns focus to the rail.
