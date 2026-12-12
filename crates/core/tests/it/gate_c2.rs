use monoharness_core::gate::{
    BacklogEventInput, CommitmentInputs, MAX_CHUNKS_PER_WAKE, PlaceHistoryEntry, is_backlog_event,
    schedule_backlog_chunks,
};
use monoharness_core::{
    ActivationTrace, CoreConfig, closeness_from_trace, context_base_level, decay_exponent,
    petrov_from_timestamps, petrov_summary, place_familiarity,
};
use monoharness_protocol::{ActorId, Audience, EventId, PlaceId, Time};

#[test]
fn petrov_guards_avoid_nan_and_closeness_familiarity_decay() {
    let now = Time::from_millis(120_000);
    assert_eq!(petrov_summary(now, now, 0, now, 0.5), 0.0);
    assert_eq!(petrov_from_timestamps(&[], now, 0.5, 1), 0.0);

    let ts = [
        Time::from_millis(100_000),
        Time::from_millis(100_000),
        Time::from_millis(105_000),
        Time::from_millis(119_999),
    ];
    for d in [0.0, 0.3, 0.5, 0.7, 1.0] {
        let b1 = petrov_from_timestamps(&ts, now, d, 1);
        let b2 = petrov_summary(
            Time::from_millis(119_999),
            Time::from_millis(100_000),
            4,
            now,
            d,
        );
        assert!(b1.is_finite() && !b1.is_nan(), "b1 non-finite for d={d}");
        assert!(b2.is_finite() && !b2.is_nan(), "b2 non-finite for d={d}");
    }

    let zero_trace = ActivationTrace::default();
    assert_eq!(closeness_from_trace(&zero_trace, now, 0.5, 5.0), 0.0);
    let crowd: Vec<&ActivationTrace> = vec![&zero_trace; 100];
    assert_eq!(place_familiarity(&zero_trace, &crowd, now, 0.5, 5.0), 0.0);
    assert_eq!(context_base_level(&zero_trace, &crowd, now, 0.5), None);

    let mut active_trace = ActivationTrace::default();
    active_trace.record(Time::from_millis(0));
    active_trace.record(Time::from_millis(60_000));
    active_trace.record(Time::from_millis(120_000));
    let t_recent = Time::from_millis(180_000);
    let t_30d = Time::from_millis(180_000 + 30 * 24 * 3_600_000);
    let d = decay_exponent(0.5);

    let c_recent = closeness_from_trace(&active_trace, t_recent, d, 5.0);
    let c_30d = closeness_from_trace(&active_trace, t_30d, d, 5.0);
    assert!(c_recent > c_30d && c_30d > 0.0);

    let f_recent = place_familiarity(&active_trace, &[&active_trace], t_recent, d, 5.0);
    let f_30d = place_familiarity(&active_trace, &[&active_trace], t_30d, d, 5.0);
    assert!(f_recent > f_30d);
}

#[test]
fn v2_backlog_chunking_caps_at_four_never_triggers_on_sleep_and_honors_commitments() {
    let cfg = CoreConfig::default();
    let now = Time::from_millis(100_000);

    assert!(!is_backlog_event(
        Time::from_millis(99_000),
        now,
        cfg.backlog_gap_ms,
        false,
    ));
    assert!(is_backlog_event(
        Time::from_millis(10_000),
        now,
        cfg.backlog_gap_ms,
        false,
    ));
    assert!(is_backlog_event(
        Time::from_millis(99_000),
        now,
        cfg.backlog_gap_ms,
        true,
    ));

    let mut events = Vec::new();
    for i in 1..=30u64 {
        events.push(BacklogEventInput {
            event_id: EventId::new(i),
            place: PlaceId::new("place-1"),
            timestamp_ms: Time::from_millis(50_000 + i * 100),
            commitments: CommitmentInputs::default(),
        });
    }
    for p in 2..=6u64 {
        let allocated = p == 6;
        events.push(BacklogEventInput {
            event_id: EventId::new(100 + p),
            place: PlaceId::new(format!("place-{p}")),
            timestamp_ms: Time::from_millis(50_000),
            commitments: CommitmentInputs {
                turn_allocated: allocated,
                ..CommitmentInputs::default()
            },
        });
    }

    let scheduled = schedule_backlog_chunks(&events, &cfg);
    assert_eq!(scheduled.handle_now.len(), MAX_CHUNKS_PER_WAKE);
    assert_eq!(scheduled.deferred.len(), 2);
    assert_eq!(scheduled.handle_now[0].place, PlaceId::new("place-6"));
    assert!(scheduled.handle_now[0].commitments.any());

    let p1_chunk = scheduled
        .handle_now
        .iter()
        .chain(scheduled.deferred.iter())
        .find(|c| c.place == PlaceId::new("place-1"))
        .expect("place-1 chunk present");
    assert_eq!(p1_chunk.event_ids.len(), 30);
    let _ = PlaceHistoryEntry {
        event_id: EventId::new(1),
        actor: ActorId::new("a"),
        audience: Audience::new([ActorId::new("a")]),
        timestamp_ms: now,
        deg_by_actor: Default::default(),
    };
}
