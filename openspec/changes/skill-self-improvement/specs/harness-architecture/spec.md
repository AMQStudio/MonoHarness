## ADDED Requirements

### Requirement: Learned knowledge is judged by recorded results
At the end of each turn the runtime SHALL record a good, bad or neutral outcome for every skill, learned procedure and
lesson used in it, based on recorded events and owner feedback. Learned procedures SHALL become active or be retired by these outcomes.

#### Scenario: Procedure that keeps failing
- **WHEN** a learned procedure is used in repeated turns that fail
- **THEN** it is retired and no longer appears in prompts

#### Scenario: Stopped by the owner
- **WHEN** the owner stops a turn
- **THEN** no outcome is counted against the skill

### Requirement: Skills may improve themselves within fixed limits
When the owner has switched it on, the runtime MAY write and adopt a new version of a skill or strategy hint. It SHALL
adopt only a version that passed the fixed check. It MUST NOT change permissions, privacy, identity, kernel
instructions, plugins, the check or its cases. The original file SHALL stay unchanged.

#### Scenario: Better version
- **WHEN** a candidate passes more held-back cases than the present version and fails none that passed before
- **THEN** it is adopted, the owner sees the difference and the result, and can undo it with one action

#### Scenario: Worse in daily use
- **WHEN** an adopted version does worse in real turns than the version before it
- **THEN** the previous version becomes active again and the activity log says why

#### Scenario: Candidate built from untrusted text
- **WHEN** the turns behind a candidate contain untrusted text
- **THEN** no candidate is made from them

#### Scenario: Skill text that claims a permission
- **WHEN** an adopted skill tells the model to use a tool that needs approval
- **THEN** the approval is still required
