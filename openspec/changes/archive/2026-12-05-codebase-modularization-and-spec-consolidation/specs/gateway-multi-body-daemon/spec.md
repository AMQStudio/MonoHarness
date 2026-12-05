# Spec Delta

## ADDED Requirements

### Requirement: Gateway Async Queues Enforce Bounded Backpressure and Avoid Poison Panics
Gateway outbound, control, usage, telemetry/UI fan-out, and adapter stdio pipelines SHALL use bounded channels with non-blocking `try_send` saturation diagnostics (never blocking inside locks or bidirectional stdio reader loops), and runtime locks in `crates/gateway` SHALL recover from poison with diagnostics instead of panicking via `.expect(...)`.

#### Scenario: Slow plugin stdout consumer triggers non-blocking bounded backpressure instead of OOM or deadlock
- **WHEN** a plugin stops reading stdin while the gateway dispatches actions or replies on the bidirectional stdio pipe
- **THEN** the bounded outbound channel reaches capacity, fails/drops non-blockingly via `try_send`, and emits a structured warning/error diagnostic without growing heap memory without bound or deadlocking the reader loop
