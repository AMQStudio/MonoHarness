# proactive-group-embed-s1 Specification

## Purpose
Defines calibrated System 1 proactive helping on unanswered group questions using semantic retrieval and relevance gating.

## Requirements

### Requirement: Calibrated System 1 proactive helping on unanswered group questions
The neural training pipeline SHALL include unaddressed group proactive-helping trajectories (distinguishing unanswered information questions with high `max_visible_mem_cos` from statements, reactions, casual banter, and answered threads) encoded with real `EmbeddingGemma 2` vectors, calibrated via temperature scaling and `CIC`, and verified against Lab offline `development` and `validation` suites without `Delta_NI` or false-speak regressions.

#### Scenario: System 1 wakes proactively on unanswered question with visible memory while staying silent on chatter
- **WHEN** an unaddressed group question matches an earlier visible group statement (`max_visible_mem_cos >= 0.65`)
- **THEN** the calibrated V2.2 controller assigns high `Wait`/`Go` probability rather than `Note`/`Silent`, while casual statements and chatter without unanswered questions remain `Silent`
