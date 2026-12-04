# Spec Delta

## ADDED Requirements

### Requirement: Gateway Async Queues Enforce Bounded Backpressure and Avoid Poison Panics
Gateway Waist-2 outbound queues, runtime control channels, and adapter stdio pipelines SHALL use bounded channels with explicit saturation diagnostics rather than unbounded memory growth, and runtime mutex acquisition in `crates/gateway` SHALL NOT crash unrelated tasks via `.lock().expect(...)` poison panics.

#### Scenario: Slow plugin stdout consumer triggers bounded backpressure instead of OOM
- **WHEN** a plugin stops reading stdin while the gateway dispatches actions
- **THEN** the bounded outbound channel reaches capacity and emits a structured warning/error diagnostic rather than growing heap memory without bound
