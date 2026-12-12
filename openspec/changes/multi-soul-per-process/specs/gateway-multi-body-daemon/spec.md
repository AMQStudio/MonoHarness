## ADDED Requirements

### Requirement: Soul registry with independent per-soul bundles
The gateway SHALL maintain a soul registry under the tenant data_dir where each soul owns an independent Core, store directory, resolved CoreConfig, SoulConfig, identity epoch, Valve/RBAC snapshot derivation, budget tracker, and wake stats. The Mono default soul SHALL exist from first boot (migrated in place) and be flagged undeletable.

#### Scenario: Existing single-soul install migrates to default soul
- **WHEN** a pre-existing single-soul data_dir starts under the new gateway
- **THEN** a registry entry for the default soul binds the existing store and config with no event rewrite, and turns without soul_id behave as before

#### Scenario:Soul state never leaks across bundles
- **WHEN** two souls process turns in the same process
- **THEN** each soul log, memory, commitments, and Valve snapshot reflect only its own events and configuration

### Requirement: Single ingress and single dispatcher consumer
The gateway SHALL keep one bounded ingress queue and one consumer task for all souls: dequeue one input, route by soul_id, process serially via the target Core. Per-soul queues or consumers SHALL NOT be introduced without an owner architecture amendment. Unknown or deleted soul targets SHALL be refused before enqueue.

#### Scenario: Dispatch preserves one-at-a-time processing
- **WHEN** inputs for two souls arrive interleaved
- **THEN** inputs are processed one at a time in dispatch order and each soul observes its own inputs in submission order

#### Scenario: Unknown soul refused before enqueue
- **WHEN** turn.submit names a soul_id that does not exist or is tombstoned
- **THEN** the request is refused with ERR_SOUL_NOT_FOUND and nothing is enqueued

### Requirement: Per-soul fairness and idle ticking
The dispatcher SHALL enforce per-soul queued-input partitions and schedule idle/sleep ticks round-robin across souls so no soul starves. Partition overflow SHALL refuse explicitly with a recorded reason, never silently truncate queued input.

#### Scenario: One busy soul cannot starve another
- **WHEN** one soul continuously submits inputs while another has due idle ticks
- **THEN** tick scheduling interleaves souls and the second soul still consolidates and wakes on schedule

### Requirement: Crash recovery with create quarantine
Registry activation SHALL be journaled (create intent, init, activation). On restart, unactivated intents SHALL be quarantined non-routable and owner-visible; activated souls SHALL recover via existing per-soul snapshot replay. Idempotent retries SHALL reconcile by idempotency key.

#### Scenario: Crash mid-create never exposes a half soul
- **WHEN** the process dies after create intent but before activation
- **THEN** restart shows the soul quarantined/incomplete, routing refuses it, and retrying the same idempotency key resolves deterministically (complete or discard, never duplicate)

### Requirement: Per-soul plugin scope over shared binaries
Each soul SHALL own its enabled plugins, plugin settings and permissions, plugin instance state, secrets references, and capability/body routing. Plugin binaries MAY be shared; instances, environments, and state SHALL be independent per soul with no shared global secret broadcast. Plugin enable or permission changes SHALL be soul configure operations subject to grant/approval rules, settable independently via TUI and API.

#### Scenario: Plugin state and secrets stay per soul
- **WHEN** two souls enable the same plugin binary with different settings and secrets references
- **THEN** each instance runs with only its own settings and secret references, and neither soul can read the other instance state or credentials

#### Scenario: Unauthorized cross-soul plugin access denied
- **WHEN** a soul, body, or plugin instance attempts another soul plugin config, state, or credential access without owner-configured sharing
- **THEN** access is refused fail-closed and the attempt is audited without logging secret values

#### Scenario: Plugin scope persists across restart per soul
- **WHEN** the tenant process restarts
- **THEN** each soul reloads only its own plugin settings and state, and routing resumes per soul without cross-soul carryover

### Requirement: OS enforcement for untrusted plugins
Untrusted out-of-process plugins SHALL run only under OS sandboxing (dedicated UID and/or mediated filesystem/network/secret access) operated by the supervisor; logical soul scoping alone SHALL NOT be claimed as confidentiality. When required sandbox support is unavailable, untrusted plugins SHALL fail closed refused to start (independent of any storage quota). The owner admin socket SHALL never be exposed to plugins.

#### Scenario: Same-UID plugin code is denied by OS, not by routing logic
- **WHEN** an untrusted plugin attempts to read a sibling soul file, credential reference, or the admin socket
- **THEN** the OS sandbox denies access (verified by integration test on supported platforms), the attempt is audited, and no secret value is exposed

#### Scenario: Unsandboxable plugin refuses to start
- **WHEN** sandbox enforcement is unavailable for an untrusted plugin in this deployment
- **THEN** the plugin is refused to start fail-closed with an explicit reason, never run unsandboxed

#### Scenario: Plugin setup under wrong soul refused
- **WHEN** a plugin pair or setup flow for soul A attempts to run under soul B context or reach the admin socket
- **THEN** it is refused fail-closed by gateway association, and held approvals for that setup remain side-effect free until bound retry under the correct soul
