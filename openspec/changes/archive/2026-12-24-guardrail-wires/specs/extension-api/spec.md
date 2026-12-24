## ADDED Requirements

### Requirement: Declared before-action hooks run and can only refuse
Before dispatching an action the gateway SHALL ask every enabled plugin that declares a
`guardrails.before_action` hook for that capability, all at the same time and within each hook's time limit.
A `deny` SHALL produce a refused receipt. An `allow` SHALL never overturn a Guardrails refusal. On timeout or
plugin failure the hook's declared `on_failure` (`allow` by default, or `deny`) SHALL apply and be recorded.
A manifest that declares any other hook event MUST be refused when it is loaded.

#### Scenario: Plugin denies an action
- **WHEN** Guardrails allow an action and a matching hook answers `deny`
- **THEN** the action is not dispatched and the model receives a refused receipt with the plugin's reason

#### Scenario: Protective hook does not answer
- **WHEN** a hook with `on_failure = "deny"` does not answer within its time limit
- **THEN** the action is refused and the timeout is recorded

#### Scenario: Ordinary hook does not answer
- **WHEN** a hook without `on_failure` does not answer within its time limit
- **THEN** the action continues, and the timeout is recorded
