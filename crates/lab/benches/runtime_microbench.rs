//! Criterion runtime microbenchmarks (`lab-v01-full-eval` §1.2): harness turn
//! framing overhead without LLM inference, hybrid memory retrieval latency,
//! and Cedar Valve policy evaluation latency.
//!
//! Criterion's statistical output (median ≈ p50 with confidence intervals over
//! its sample set, plus the per-benchmark sample JSON it persists under
//! `target/criterion/`) provides the p50/p95/p99 latency distribution for the
//! retrieval and policy-evaluation benches below. Run with:
//! `cargo bench -p monoharness-lab --bench runtime_microbench`

#![forbid(unsafe_code)]

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use monoharness_core::{Core, CoreConfig, Doors, Input, MemStore, NoopDoors};
use monoharness_lab::engineering_bench::{
    RecallBenchFixture, bench_authorized_action, bench_valve,
};
use monoharness_protocol::{ActorId, CapabilityFlags, CapabilityId, Time};
use monoharness_valve::{ValveConfig, compile_attested_roles};

fn bench_harness_turn_overhead(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/harness_turn_overhead");
    group.throughput(Throughput::Elements(1));
    group.bench_function("tick_step_noop_doors", |b| {
        let mut core = Core::open(
            MemStore::new(),
            CoreConfig {
                seed: 42,
                ..CoreConfig::default()
            },
        )
        .unwrap();
        let mut doors = NoopDoors;
        let mut now_ms = 1_000_000_u64;
        b.iter(|| {
            now_ms += 1;
            let effects = core
                .step(Input::Tick, Time::from_millis(now_ms), &mut doors)
                .unwrap();
            black_box(effects.len())
        });
    });
    group.finish();
}

fn bench_memory_hybrid_recall(c: &mut Criterion) {
    let mut group = c.benchmark_group("runtime/memory_hybrid_recall");
    for entries in [64_usize, 500, 2_000] {
        let fixture = RecallBenchFixture::new(entries);
        group.throughput(Throughput::Elements(1));
        group.bench_with_input(BenchmarkId::from_parameter(entries), &fixture, |b, fx| {
            b.iter(|| black_box(fx.run_recall().unwrap()));
        });
    }
    group.finish();
}

fn bench_cedar_valve_eval(c: &mut Criterion) {
    let valve = bench_valve().unwrap();
    let actor = ActorId::new("alice");
    let capability = CapabilityId::new("chat.speak");
    let roles = compile_attested_roles(&actor, None, valve.snapshot(), &ValveConfig::default());
    let flags = CapabilityFlags {
        communicative: true,
        identity_changing: false,
        irreversible: false,
        pin_static_core: true,
        gateway_internal: false,
        ..CapabilityFlags::default()
    };
    let bundle = valve.bundle().clone();

    let mut group = c.benchmark_group("runtime/cedar_valve_policy_eval");
    group.bench_function("cedar_eval_action", |b| {
        b.iter(|| {
            black_box(bundle.eval_action(&actor, roles, &capability, flags));
        });
    });
    group.bench_function("valve_action_door_authorized", |b| {
        let mut door_valve = bench_valve().unwrap();
        b.iter(|| {
            let mut action = bench_authorized_action();
            black_box(door_valve.action(&mut action));
        });
    });
    group.finish();
    black_box(&valve);
}

criterion_group!(
    benches,
    bench_harness_turn_overhead,
    bench_memory_hybrid_recall,
    bench_cedar_valve_eval
);
criterion_main!(benches);
