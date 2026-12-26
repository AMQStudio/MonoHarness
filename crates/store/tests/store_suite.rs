//! Integration and conformance tests for `monoharness-store`.

use std::fs;
use std::io::Write;

use monoharness_core::{
    ActivationTrace, Core, CoreConfig, CoreError, EventFormatError, EventKind, EventRecord, Input,
    LogSeq, NoopDoors, NumericFeatures, RecallQuery, ReplayMode, Store, StoreError, decay_exponent,
    replay_from_checkpoint,
};
use monoharness_protocol::{
    ActorId, AttachmentHandle, Audience, EmbeddingTag, EventId, ModalitySlot, OpaquePayload,
    OriginActor, Percept, PlaceId, TaggedEmbedding, Taint, Time,
};
use monoharness_store::{
    BruteForceFlatIndex, DEFAULT_FADE_THRESHOLD, FadeCandidate, ForgetSelector, IdBitmap,
    SegmentedStore, StoreConfig, SynchronousMode, VectorIndex, raw_byte_scan_dir, shards,
    snapshots, text,
};
use proptest::prelude::*;
use tempfile::TempDir;

fn make_percept_record(actor: &str, place: &str, ts_ms: u64, body: &[u8]) -> EventRecord {
    EventRecord::new_root(
        EventKind::Percept,
        Time::from_millis(ts_ms),
        ActorId::new(actor),
        PlaceId::new(place),
        Audience::new([ActorId::new(actor), ActorId::new("soul")]),
        OriginActor::new(ActorId::new(actor)),
        Taint::Trusted,
        NumericFeatures::default(),
        OpaquePayload::from_bytes(body),
        Vec::new(),
        None,
    )
}

fn tag(ver: &str, dim: u32, regime: &str) -> EmbeddingTag {
    EmbeddingTag {
        embed_model_ver: ver.to_owned(),
        dim_d: dim,
        prompt_regime_id: regime.to_owned(),
    }
}

fn deterministic_vec(dim: usize, seed: usize) -> Vec<f32> {
    let mut v = Vec::with_capacity(dim);
    for i in 0..dim {
        let angle = ((seed * 31 + i * 17) % 360) as f32 * (std::f32::consts::PI / 180.0);
        v.push(angle.sin() + 0.1 * ((i + seed) % 5) as f32);
    }
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

#[test]
fn hot_db_pragmas_transactional_append_and_ordered_scan_across_shards() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path()).with_synchronous(SynchronousMode::Full);
    let mut store = SegmentedStore::open(cfg.clone()).unwrap();

    // Verify WAL mode, secure_delete = ON, synchronous >= NORMAL, and FTS5 'secure-delete'=1.
    store
        .with_hot_connection(|conn| {
            let jm: String = conn
                .query_row("PRAGMA journal_mode", [], |r| r.get(0))
                .unwrap();
            assert_eq!(jm.to_lowercase(), "wal");
            let sd: i64 = conn
                .query_row("PRAGMA secure_delete", [], |r| r.get(0))
                .unwrap();
            assert_eq!(sd, 1);
            let sync: i64 = conn
                .query_row("PRAGMA synchronous", [], |r| r.get(0))
                .unwrap();
            assert!(sync >= 1);
            assert!(text::is_fts5_secure_delete_enabled(conn, "hot_fts")?);
            Ok(())
        })
        .unwrap();

    let mut ids = Vec::new();
    for i in 1..=6_u64 {
        let rec = make_percept_record(
            "alice",
            "room1",
            1_000 * i,
            format!("event payload number {i} alpha_keyword_{i}").as_bytes(),
        );
        let id = store.append(rec).unwrap();
        ids.push(id);
    }

    // Duplicate explicit event id fails transactionally without advancing LogSeq or polluting FTS5.
    let mut dup = make_percept_record("alice", "room1", 7_000, b"duplicate_should_not_appear");
    dup.id = ids[0];
    assert!(matches!(
        store.append(dup),
        Err(StoreError::AppendFailed(_))
    ));

    // Seal events 1..=3 into a read-only temporal shard.
    let shard = store
        .seal_through_seq(LogSeq::new(3), Time::from_millis(10_000))
        .unwrap()
        .expect("shard created");
    assert_eq!(shard.min_seq, LogSeq::new(1));
    assert_eq!(shard.max_seq, LogSeq::new(3));

    let shard_path = shard.path(&cfg.shards_dir());
    let perms = fs::metadata(&shard_path).unwrap().permissions();
    assert!(perms.readonly(), "sealed shard must be read-only");
    shards::verify_shard_checksum(&shard, &cfg.shards_dir()).unwrap();

    // Verify per-shard FTS5 has 'secure-delete'=1.
    {
        let shard_conn = monoharness_store::schema::open_read_only(&shard_path).unwrap();
        assert!(text::is_fts5_secure_delete_enabled(&shard_conn, "shard_fts").unwrap());
    }

    // Unioned read_after_seq and read_in_order across shard + hot boundary.
    let all = store.read_after_seq(None, 100).unwrap();
    assert_eq!(all.len(), 6);
    for (idx, rec) in all.iter().enumerate() {
        assert_eq!(rec.seq, LogSeq::new((idx + 1) as u64));
        assert_eq!(rec.id, ids[idx]);
    }

    let tail = store.read_in_order(Some(ids[1]), 3).unwrap();
    assert_eq!(tail.len(), 3);
    assert_eq!(tail[0].id, ids[2]); // from shard
    assert_eq!(tail[1].id, ids[3]); // from hot.db
    assert_eq!(tail[2].id, ids[4]); // from hot.db

    // Point get across shard and hot.db.
    assert!(store.get(ids[0]).unwrap().is_some());
    assert!(store.get(ids[5]).unwrap().is_some());
    assert!(matches!(
        store.read_in_order(Some(EventId::new(999_999)), 10),
        Err(StoreError::NotFound(_))
    ));

    // Reopen existing store and verify LogSeq continues monotonically.
    drop(store);
    let mut reopened = SegmentedStore::open(cfg).unwrap();
    let id7 = reopened
        .append(make_percept_record(
            "alice",
            "room1",
            7_000,
            b"query for alpha_keyword_2 and alpha_keyword_5",
        ))
        .unwrap();
    let ev7 = reopened.get(id7).unwrap().unwrap();
    assert_eq!(ev7.seq, LogSeq::new(7));

    // Text search spans both sealed shard (alpha_keyword_2) and hot.db (alpha_keyword_5).
    let text_hits = reopened.candidates_by_text(id7, 10).unwrap();
    assert!(text_hits.contains(&ids[1]), "expected shard hit id 2");
    assert!(text_hits.contains(&ids[4]), "expected hot hit id 5");
}

#[test]
fn format_version_upcast_does_not_rewrite_stored_bytes_and_rejects_future_versions() {
    let dir = TempDir::new().unwrap();
    let mut store = SegmentedStore::open(StoreConfig::new(dir.path())).unwrap();

    let raw_legacy =
        EventRecord::encode_with_version_for_test(EventKind::Percept, 1, EventId::new(10));
    let seq1 = store
        .insert_raw_record_bytes(
            EventId::new(10),
            EventKind::Percept,
            1,
            Time::from_millis(500),
            &ActorId::new("bob"),
            &PlaceId::new("chat"),
            &Audience::new([ActorId::new("bob"), ActorId::new("soul")]),
            &OriginActor::new(ActorId::new("bob")),
            Taint::Untrusted,
            raw_legacy.clone(),
        )
        .unwrap();

    let legacy_err = store.get(EventId::new(10)).unwrap_err();
    assert!(matches!(
        legacy_err,
        StoreError::EventFormat(EventFormatError::UnsupportedLegacyVersion { .. })
    ));
    assert_eq!(
        store.raw_bytes_at(seq1).unwrap().as_deref(),
        Some(raw_legacy.as_slice()),
        "store must never rewrite stored bytes on rejected version"
    );

    // Future version must fail loudly naming format and both versions.
    let future_raw =
        EventRecord::encode_with_version_for_test(EventKind::Percept, 99, EventId::new(11));
    store
        .insert_raw_record_bytes(
            EventId::new(11),
            EventKind::Percept,
            99,
            Time::from_millis(600),
            &ActorId::new("bob"),
            &PlaceId::new("chat"),
            &Audience::new([ActorId::new("bob")]),
            &OriginActor::new(ActorId::new("bob")),
            Taint::Untrusted,
            future_raw,
        )
        .unwrap();

    let err = store.get(EventId::new(11)).unwrap_err();
    match err {
        StoreError::EventFormat(EventFormatError::UnsupportedFutureVersion {
            format,
            supported_version,
        }) => {
            assert_eq!(format.kind, EventKind::Percept);
            assert_eq!(format.version, 99);
            assert_eq!(supported_version, EventKind::Percept.current_version());
        }
        other => panic!("expected UnsupportedFutureVersion, got {other:?}"),
    }
}

fn run_vector_backend_conformance(index: &mut dyn VectorIndex) {
    let dim = 32_u32;
    let p_v2 = tag("egemma2-256", dim, "t_d");
    let p_v1 = tag("egemma-300m", dim, "t_d");

    // Insert 500 vectors into p_v2 and 20 vectors into p_v1 (non-mixing check).
    for i in 1..=500_u64 {
        let v = deterministic_vec(dim as usize, i as usize);
        index.insert(&p_v2, EventId::new(i), &v).unwrap();
    }
    for i in 1001..=1020_u64 {
        let v = deterministic_vec(dim as usize, (i - 1000) as usize);
        index.insert(&p_v1, EventId::new(i), &v).unwrap();
    }
    assert_eq!(index.partition_len(&p_v2), 500);
    assert_eq!(index.partition_len(&p_v1), 20);

    // Partition non-mixing: querying p_v1 never returns p_v2 ids, and vice versa.
    let q = deterministic_vec(dim as usize, 5);
    let hits_v1 = index.search(&p_v1, &q, 10, &IdBitmap::allow_all()).unwrap();
    assert!(!hits_v1.is_empty());
    assert!(hits_v1.iter().all(|(id, _)| id.as_u64() >= 1001));

    let hits_v2 = index.search(&p_v2, &q, 10, &IdBitmap::allow_all()).unwrap();
    assert!(!hits_v2.is_empty());
    assert!(hits_v2.iter().all(|(id, _)| id.as_u64() <= 500));
    assert_eq!(hits_v2[0].0, EventId::new(5));

    // Low-selectivity traversal-time filtering (1% selectivity = 5 out of 500 vectors).
    let low_sel_ids = [
        EventId::new(50),
        EventId::new(150),
        EventId::new(250),
        EventId::new(350),
        EventId::new(450),
    ];
    let filter = IdBitmap::from_ids(low_sel_ids);
    let filtered = index.search(&p_v2, &q, 5, &filter).unwrap();
    assert!(
        !filtered.is_empty(),
        "low-selectivity traversal filter must return valid candidates"
    );
    for (id, _) in &filtered {
        assert!(
            low_sel_ids.contains(id),
            "filtered search leaked non-visible id {id}"
        );
    }

    // Remove and ensure removed vector is never returned even under allow_all.
    assert!(index.remove(&p_v2, EventId::new(5)).unwrap());
    assert!(!index.contains(&p_v2, EventId::new(5)));
    let after_rm = index.search(&p_v2, &q, 10, &IdBitmap::allow_all()).unwrap();
    assert!(after_rm.iter().all(|(id, _)| *id != EventId::new(5)));

    // Rebuild partition with subset.
    let subset = vec![
        (EventId::new(42), deterministic_vec(dim as usize, 42)),
        (EventId::new(43), deterministic_vec(dim as usize, 43)),
    ];
    index.rebuild_partition(&p_v2, &subset).unwrap();
    assert_eq!(index.partition_len(&p_v2), 2);
    let after_rebuild = index
        .search(
            &p_v2,
            &deterministic_vec(dim as usize, 42),
            5,
            &IdBitmap::allow_all(),
        )
        .unwrap();
    assert_eq!(after_rebuild.len(), 2);
    assert_eq!(after_rebuild[0].0, EventId::new(42));
}

#[test]
fn default_backend_selection_and_reopen_vector_reload() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path());
    let mut store = SegmentedStore::open(cfg.clone()).unwrap();

    let id = store
        .append(make_percept_record(
            "alice",
            "room",
            1_000,
            b"vector reload check",
        ))
        .unwrap();
    let part = tag("egemma2-256", 16, "t_d");
    let vec = deterministic_vec(16, 7);
    store
        .insert_vector(
            id,
            TaggedEmbedding {
                tag: part.clone(),
                values: vec.clone(),
            },
        )
        .unwrap();
    drop(store);

    let reopened = SegmentedStore::open(cfg).unwrap();
    let hits = reopened.candidates_by_vector(&part, &vec, 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, id);
}

#[test]
fn vector_backends_all_pass_trait_conformance_suite() {
    let mut flat = BruteForceFlatIndex::new();
    run_vector_backend_conformance(&mut flat);
}

#[test]
fn snapshot_round_trip_and_corruption_detection_with_core_open() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path());

    {
        let store = SegmentedStore::open(cfg.clone()).unwrap();
        let mut core = Core::open(store, CoreConfig::default()).unwrap();

        let p1 = Percept::minimal(
            ActorId::new("alice"),
            PlaceId::new("chat"),
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            Time::from_millis(1_000),
            OpaquePayload::from_bytes(b"hello before snapshot"),
        );
        core.step(
            monoharness_core::Input::Percept(Box::new(p1)),
            Time::from_millis(1_000),
            &mut NoopDoors,
        )
        .unwrap();

        let ckpt = core.take_snapshot("snap_alpha").unwrap();
        assert_eq!(ckpt.snapshot_id, "snap_alpha");
        assert!(ckpt.cursor > LogSeq::ZERO);

        let p2 = Percept::minimal(
            ActorId::new("alice"),
            PlaceId::new("chat"),
            Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
            Time::from_millis(2_000),
            OpaquePayload::from_bytes(b"hello after snapshot"),
        );
        core.step(
            monoharness_core::Input::Percept(Box::new(p2)),
            Time::from_millis(2_000),
            &mut NoopDoors,
        )
        .unwrap();
    }

    // Reopen via Core::open: loads snapshot and replays only tail events after cursor.
    let reopened_store = SegmentedStore::open(cfg.clone()).unwrap();
    let core2 = Core::open(reopened_store, CoreConfig::default()).unwrap();
    let report = core2.recovery_report();
    assert!(report.snapshot_cursor.is_some());
    assert!(report.replayed_events >= 2);
    drop(core2);

    // Corrupt a byte in the snapshot file on disk and verify Core::open fails loudly naming snap_alpha.
    let snap_files = snapshots::list_snapshot_files(&cfg.snapshots_dir()).unwrap();
    let snap_path = snap_files.last().unwrap();
    let mut bytes = fs::read(snap_path).unwrap();
    let last_idx = bytes.len() - 1;
    bytes[last_idx] ^= 0x5A;
    {
        let mut f = fs::File::create(snap_path).unwrap();
        f.write_all(&bytes).unwrap();
        f.sync_all().unwrap();
    }

    let corrupted_store = SegmentedStore::open(cfg).unwrap();
    let err = Core::open(corrupted_store, CoreConfig::default()).unwrap_err();
    match err {
        CoreError::Store(StoreError::SnapshotCorrupted { snapshot_id, .. })
        | CoreError::SnapshotChecksumMismatch { snapshot_id, .. } => {
            assert_eq!(snapshot_id, "snap_alpha");
        }
        other => panic!("expected SnapshotCorrupted naming 'snap_alpha', got {other:?}"),
    }
}

#[test]
fn hard_forget_scrubs_all_files_zero_residue_and_no_resurrection() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path());
    let mut store = SegmentedStore::open(cfg.clone()).unwrap();

    let secret_str = "TOP_SECRET_FORGET_FIXTURE_987654321";
    let keep_str = "BENIGN_SURVIVING_MEMORY_12345";

    let mut rec1 = make_percept_record("alice", "dm", 1_000, secret_str.as_bytes());
    rec1.attachments.push(AttachmentHandle {
        handle_id: "att_secret_1".to_owned(),
        modality_slot: ModalitySlot::Image,
        byte_len: 1024,
        expires_at_ms: Time::from_millis(99_000),
        embed_model_ver: "egemma2-256".to_owned(),
        filename: None,
    });
    let id_secret_in_shard = store.append(rec1).unwrap();

    let rec2 = make_percept_record("bob", "public", 2_000, keep_str.as_bytes());
    let id_keep = store.append(rec2).unwrap();

    // Seal events 1..=2 so the secret lives inside a read-only temporal shard!
    let _shard = store
        .seal_through_seq(LogSeq::new(2), Time::from_millis(2_500))
        .unwrap()
        .unwrap();

    // Also add a second secret event in hot.db + vectors + a pre-forget snapshot containing it.
    let mut rec3 = make_percept_record("alice", "dm", 3_000, secret_str.as_bytes());
    let id_secret_in_hot = store.append(rec3.clone()).unwrap();
    rec3.id = id_secret_in_hot;
    rec3.seq = LogSeq::new(3);
    let mut pre_state = monoharness_core::CoreState::new();
    pre_state.apply_event(&rec3);
    let pre_bytes = pre_state.encode_snapshot();
    let pre_blake3 = monoharness_core::blake3::hash(&pre_bytes);
    store
        .snapshot(monoharness_core::SnapshotCheckpoint {
            snapshot_id: "pre_forget_with_unconsumed_secret".to_owned(),
            cursor: LogSeq::new(3),
            epoch: 0,
            bytes: pre_bytes,
            blake3: pre_blake3,
        })
        .unwrap();

    let part = tag("egemma2-256", 16, "t_d");
    store
        .insert_vector(
            id_secret_in_shard,
            TaggedEmbedding {
                tag: part.clone(),
                values: deterministic_vec(16, 1),
            },
        )
        .unwrap();
    store
        .insert_vector(
            id_secret_in_hot,
            TaggedEmbedding {
                tag: part.clone(),
                values: deterministic_vec(16, 2),
            },
        )
        .unwrap();
    store
        .insert_vector(
            id_keep,
            TaggedEmbedding {
                tag: part.clone(),
                values: deterministic_vec(16, 3),
            },
        )
        .unwrap();

    // Verify secret bytes exist on disk before hard_forget.
    let pre_hits = raw_byte_scan_dir(dir.path(), &[secret_str.as_bytes()]).unwrap();
    assert!(!pre_hits.is_empty(), "fixture secret must exist pre-forget");

    // Execute atomic hard_forget for actor "alice" (covers both shard event and hot event).
    let report = store
        .hard_forget(&ForgetSelector::actors(
            [ActorId::new("alice")],
            Time::from_millis(5_000),
        ))
        .unwrap();
    assert_eq!(report.epoch, 1);
    assert!(report.byte_scan_clean);
    assert!(report.erased_event_ids.contains(&id_secret_in_shard));
    assert!(report.erased_event_ids.contains(&id_secret_in_hot));
    assert!(!report.erased_event_ids.contains(&id_keep));

    // Explicit raw byte scan check across hot.db, WAL/SHM, shards, FTS shadow tables, and snapshots.
    let post_hits = raw_byte_scan_dir(dir.path(), &[secret_str.as_bytes()]).unwrap();
    assert!(
        post_hits.is_empty(),
        "raw byte scan found residue after hard_forget: {post_hits:?}"
    );

    // Vector search no longer returns erased events, only surviving event.
    let vec_hits = store
        .candidates_by_vector(&part, &deterministic_vec(16, 1), 10)
        .unwrap();
    assert_eq!(vec_hits.len(), 1);
    assert_eq!(vec_hits[0].0, id_keep);

    // Text search no longer finds erased events.
    let query_ev = store
        .append(make_percept_record(
            "bob",
            "public",
            6_000,
            b"TOP_SECRET_FORGET_FIXTURE_987654321 BENIGN_SURVIVING_MEMORY_12345",
        ))
        .unwrap();
    let fts_hits = store.candidates_by_text(query_ev, 10).unwrap();
    assert_eq!(fts_hits, vec![id_keep]);

    // Replay / Core::open after hard_forget: erased items never resurrect & Trace-Pinned clean.
    let replay_rep = replay_from_checkpoint(
        &store,
        store.latest_checkpoint().unwrap().as_ref(),
        ReplayMode::Pinned,
    )
    .unwrap();
    assert!(replay_rep.is_exact());

    let core = Core::open(store, CoreConfig::default()).unwrap();
    assert_eq!(core.state().epoch, 1);
    assert!(core.store().get(id_secret_in_shard).unwrap().is_none());
    assert!(core.store().get(id_secret_in_hot).unwrap().is_none());
    assert!(core.store().get(id_keep).unwrap().is_some());
}

#[test]
fn vector_fade_releases_vectors_below_petrov_threshold_while_keeping_events() {
    let dir = TempDir::new().unwrap();
    let mut store = SegmentedStore::open(StoreConfig::new(dir.path())).unwrap();

    let ev_old = store
        .append(make_percept_record(
            "alice",
            "room",
            0,
            b"ancient faded event payload",
        ))
        .unwrap();
    let now_31d = Time::from_millis(31 * 24 * 3_600_000);
    let ev_fresh = store
        .append(make_percept_record(
            "alice",
            "room",
            now_31d.as_millis() - 60_000,
            b"recent fresh event payload",
        ))
        .unwrap();

    let part = tag("egemma2-256", 16, "t_d");
    store
        .insert_vector(
            ev_old,
            TaggedEmbedding {
                tag: part.clone(),
                values: deterministic_vec(16, 10),
            },
        )
        .unwrap();
    store
        .insert_vector(
            ev_fresh,
            TaggedEmbedding {
                tag: part.clone(),
                values: deterministic_vec(16, 11),
            },
        )
        .unwrap();

    let d = decay_exponent(0.5);
    let mut t_old = ActivationTrace::default();
    t_old.record(Time::from_millis(0));
    assert!(t_old.base_level(now_31d, d) < DEFAULT_FADE_THRESHOLD);
    let mut t_fresh = ActivationTrace::default();
    t_fresh.record(Time::from_millis(now_31d.as_millis() - 60_000));
    let candidates = vec![
        FadeCandidate {
            event_id: ev_old,
            trace: t_old,
        },
        FadeCandidate {
            event_id: ev_fresh,
            trace: t_fresh,
        },
    ];
    // Neutral threshold (-inf) releases nothing.
    let neutral_rep = store
        .fade_vectors(&candidates, now_31d, d, f64::NEG_INFINITY)
        .unwrap();
    assert!(neutral_rep.released_event_ids.is_empty());

    // Petrov threshold B < -3.29 releases ev_old (31 days, 1 use => B ~ -3.307 < -3.29) and keeps ev_fresh.
    let fade_rep = store
        .fade_vectors(&candidates, now_31d, d, DEFAULT_FADE_THRESHOLD)
        .unwrap();
    assert_eq!(fade_rep.released_event_ids, vec![ev_old]);

    // Also test explicit fade_vectors with FadeCandidate on ev_fresh when advanced 31 more days.
    let far_future = Time::from_millis(now_31d.as_millis() + 31 * 24 * 3_600_000);
    let explicit_rep = store
        .fade_vectors(
            &[FadeCandidate {
                event_id: ev_fresh,
                trace: t_fresh,
            }],
            far_future,
            d,
            DEFAULT_FADE_THRESHOLD,
        )
        .unwrap();
    assert_eq!(explicit_rep.released_event_ids, vec![ev_fresh]);
    let after_explicit = store
        .candidates_by_vector(&part, &deterministic_vec(16, 11), 10)
        .unwrap();
    assert!(after_explicit.is_empty());

    // Re-insert ev_fresh for the remaining check below.
    store
        .insert_vector(
            ev_fresh,
            TaggedEmbedding {
                tag: part.clone(),
                values: deterministic_vec(16, 11),
            },
        )
        .unwrap();

    // Vector for ev_old is gone from VectorIndex, while ev_fresh remains.
    let vec_hits = store
        .candidates_by_vector(&part, &deterministic_vec(16, 10), 10)
        .unwrap();
    assert_eq!(vec_hits.len(), 1);
    assert_eq!(vec_hits[0].0, ev_fresh);

    // Event itself is still in the log and searchable by text!
    let kept_old = store
        .get(ev_old)
        .unwrap()
        .expect("event must remain in log");
    assert_eq!(kept_old.payload.as_bytes(), b"ancient faded event payload");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]

    #[test]
    fn prop_logseq_strictly_monotonic_across_appends_and_sealing(seal_at in 1usize..=8, total in 8usize..=16) {
        let dir = TempDir::new().unwrap();
        let mut store = SegmentedStore::open(
            StoreConfig::new(dir.path())
        ).unwrap();

        let mut ids = Vec::with_capacity(total);
        for i in 0..total {
            let id = store.append(make_percept_record(
                "prop_actor",
                "prop_place",
                (i as u64 + 1) * 100,
                format!("prop payload {i}").as_bytes(),
            )).unwrap();
            ids.push(id);
        }

        let _ = store.seal_through_seq(LogSeq::new(seal_at as u64), Time::from_millis(99_999)).unwrap();
        let extra = store.append(make_percept_record("prop_actor", "prop_place", 10_000, b"tail")).unwrap();
        ids.push(extra);

        let all = store.read_after_seq(None, 1000).unwrap();
        prop_assert_eq!(all.len(), ids.len());
        for w in all.windows(2) {
            prop_assert!(w[0].seq < w[1].seq);
        }
        for (i, rec) in all.iter().enumerate() {
            prop_assert_eq!(rec.id, ids[i]);
        }
    }
}

#[test]
fn config_loader_rejects_unknown_key_out_of_range_missing_path_and_preserves_formatting_digest() {
    use monoharness_store::{
        ConfigLoadError, default_loaded_core_config, load_core_config_file,
        load_core_config_or_default,
    };

    let dir = TempDir::new().unwrap();

    // 1. Canonical digest is invariant to formatting / whitespace / key ordering.
    let default_loaded = default_loaded_core_config().unwrap();
    let reformatted_path = dir.path().join("reformatted.json");
    std::fs::write(&reformatted_path, r#"{ "format_version": 1 }"#).unwrap();
    let loaded_reformatted = load_core_config_file(&reformatted_path).unwrap();
    assert_eq!(loaded_reformatted.digest, default_loaded.digest);

    // 2. Edited field yields a different digest.
    let edited_path = dir.path().join("edited.json");
    std::fs::write(
        &edited_path,
        r#"{ "format_version": 1, "certainty_bar": 0.72 }"#,
    )
    .unwrap();
    let loaded_edited = load_core_config_file(&edited_path).unwrap();
    assert_ne!(loaded_edited.digest, default_loaded.digest);

    // 3. Unknown key fails naming the unknown key.
    let unknown_path = dir.path().join("unknown_key.json");
    std::fs::write(
        &unknown_path,
        r#"{ "format_version": 1, "bogus_disposition_xyz": 0.1 }"#,
    )
    .unwrap();
    let err_unknown = load_core_config_file(&unknown_path).expect_err("reject unknown key");
    assert!(
        err_unknown.to_string().contains("bogus_disposition_xyz"),
        "err={err_unknown}"
    );

    // 4. Out-of-range value fails naming field.
    let range_path = dir.path().join("bad_range.json");
    std::fs::write(
        &range_path,
        r#"{ "format_version": 1, "max_wait_ms": 0.0 }"#,
    )
    .unwrap();
    let err_range = load_core_config_file(&range_path).expect_err("reject out of range");
    assert!(
        err_range.to_string().contains("max_wait_ms"),
        "msg={err_range}"
    );

    // 5. Missing explicit path fails naming path and does not fall back to default.
    let missing_path = dir.path().join("does_not_exist.json");
    let err_missing =
        load_core_config_or_default(Some(&missing_path)).expect_err("reject missing explicit path");
    assert!(matches!(err_missing, ConfigLoadError::Read { .. }));
    assert!(
        err_missing.to_string().contains("does_not_exist.json"),
        "err={err_missing}"
    );
}

#[test]
fn hard_forget_never_erases_config_loaded_and_post_erasure_replay_uses_recorded_config() {
    use monoharness_core::{Core, Input, NoopDoors};
    use monoharness_protocol::{ActorId, Audience, OpaquePayload, Percept, PlaceId};
    use monoharness_store::ForgetSelector;

    let dir = TempDir::new().unwrap();
    let store = SegmentedStore::open(StoreConfig::new(dir.path())).unwrap();

    let cfg_b = CoreConfig {
        seed: 77,
        ..CoreConfig::default()
    };

    let mut core = Core::open(store, cfg_b.clone()).unwrap();
    let mut p_secret = Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new("room:secret"),
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        Time::from_millis(1_000),
        OpaquePayload::from_bytes(b"SECRET_BEFORE_FORGET_TOKEN"),
    );
    p_secret.named = vec![ActorId::new("soul")];
    core.step(
        Input::Percept(Box::new(p_secret)),
        Time::from_millis(1_000),
        &mut NoopDoors,
    )
    .unwrap();

    let events_pre = core.store().read_in_order(None, usize::MAX).unwrap();
    let cfg_ev_id = events_pre
        .iter()
        .find(|e| e.kind == EventKind::ConfigLoaded)
        .expect("config_loaded present")
        .id;
    drop(core);

    // Even if someone passes config_loaded's EventId and actor="core" to hard_forget, it survives!
    let mut store = SegmentedStore::open(StoreConfig::new(dir.path())).unwrap();
    store
        .seal_through_seq(LogSeq::new(1), Time::from_millis(1_500))
        .unwrap();
    let mut selector = ForgetSelector::actors(
        [ActorId::new("alice"), ActorId::new("core")],
        Time::from_millis(2_000),
    );
    selector.event_ids.push(cfg_ev_id);
    let report = store.hard_forget(&selector).unwrap();
    assert!(!report.erased_event_ids.contains(&cfg_ev_id));

    let surviving = store.read_in_order(None, usize::MAX).unwrap();
    assert!(
        surviving
            .iter()
            .any(|e| e.id == cfg_ev_id && e.kind == EventKind::ConfigLoaded),
        "config_loaded must survive hard_forget"
    );

    let mut core_post = Core::open(store, cfg_b).unwrap();
    assert_eq!(
        core_post
            .store()
            .read_in_order(None, usize::MAX)
            .unwrap()
            .iter()
            .filter(|e| e.kind == EventKind::ConfigLoaded)
            .count(),
        1,
        "reopening with same cfg_b after hard_forget must not append another config_loaded"
    );

    let mut p_after = Percept::minimal(
        ActorId::new("bob"),
        PlaceId::new("room:public"),
        Audience::new([ActorId::new("bob"), ActorId::new("soul")]),
        Time::from_millis(3_000),
        OpaquePayload::from_bytes(b"post forget under B"),
    );
    p_after.named = vec![ActorId::new("soul")];
    core_post
        .step(
            Input::Percept(Box::new(p_after)),
            Time::from_millis(3_000),
            &mut NoopDoors,
        )
        .unwrap();

    let rep = replay_from_checkpoint(
        core_post.store(),
        core_post.store().latest_checkpoint().unwrap().as_ref(),
        ReplayMode::Pinned,
    )
    .unwrap();
    assert!(rep.is_exact(), "divergence: {:?}", rep.mismatches);
    assert_eq!(rep.verified_decisions, 1);

    let full_rep = replay_from_checkpoint(core_post.store(), None, ReplayMode::Pinned).unwrap();
    assert!(
        full_rep.is_exact(),
        "full replay divergence: {:?}",
        full_rep.mismatches
    );
}

#[test]
fn e2e_core_step_auto_indexes_vectors_paraphrase_recall_and_backfill_on_reopen() {
    use monoharness_protocol::VisibleScope;

    let dir = TempDir::new().unwrap();
    let store_cfg = StoreConfig::new(dir.path());
    let store = SegmentedStore::open(store_cfg.clone()).unwrap();
    let mut core = Core::open(store, CoreConfig::default()).unwrap();
    let mut doors = NoopDoors;

    let emb_tag = tag("embeddinggemma-2", 256, "t_d");
    let make_256 = |axis0: f32, axis1: f32, axis2: f32| -> TaggedEmbedding {
        let mut vals = vec![0.0_f32; 256];
        vals[0] = axis0;
        vals[1] = axis1;
        vals[2] = axis2;
        TaggedEmbedding {
            tag: emb_tag.clone(),
            values: vals,
        }
    };

    // 1. Step a percept with a 256-dim EmbeddingGemma 2 vector (ZERO manual insert_vector calls).
    let mut p_allergy = Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new("room:kitchen"),
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        Time::from_millis(1_000),
        OpaquePayload::from_bytes(b"The patient avoids shellfish due to severe hives.".to_vec()),
    );
    p_allergy.embeddings = vec![make_256(0.98, 0.19, 0.0)];
    core.step(
        Input::Percept(Box::new(p_allergy)),
        Time::from_millis(1_000),
        &mut doors,
    )
    .unwrap();

    // Distractor with zero semantic alignment.
    let mut p_weather = Percept::minimal(
        ActorId::new("alice"),
        PlaceId::new("room:kitchen"),
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        Time::from_millis(2_000),
        OpaquePayload::from_bytes(b"Clear skies expected across the bay tomorrow.".to_vec()),
    );
    p_weather.embeddings = vec![make_256(0.0, 0.0, 1.0)];
    core.step(
        Input::Percept(Box::new(p_weather)),
        Time::from_millis(2_000),
        &mut doors,
    )
    .unwrap();

    let events = core.store().read_in_order(None, 50).unwrap();
    let allergy_id = events
        .iter()
        .find(|e| {
            e.payload
                .as_bytes()
                .starts_with(b"The patient avoids shellfish")
        })
        .expect("allergy event stored")
        .id;
    let weather_id = events
        .iter()
        .find(|e| e.payload.as_bytes().starts_with(b"Clear skies"))
        .expect("weather event stored")
        .id;

    // Verify `event_vectors` row was auto-created in hot.db.
    core.store()
        .with_hot_connection(|conn| {
            let cnt: i64 = conn
                .query_row(
                    "SELECT count(*) FROM event_vectors WHERE event_id = ?1 AND faded = 0",
                    [allergy_id.as_u64() as i64],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(cnt, 1, "event_vectors row must be populated by append");
            Ok(())
        })
        .unwrap();

    // Paraphrase query with ZERO shared lexical keywords.
    let paraphrase_emb = make_256(0.95, 0.31, 0.0);
    let direct_hits = core
        .store()
        .candidates_by_vector(&emb_tag, &paraphrase_emb.values, 5)
        .unwrap();
    assert_eq!(direct_hits[0].0, allergy_id);

    let mut q_para = RecallQuery::new(VisibleScope::new(
        Audience::new([ActorId::new("alice"), ActorId::new("soul")]),
        Some(PlaceId::new("room:kitchen")),
    ));
    q_para.time_mode = monoharness_core::recall::RecallTimeMode::CurrentOnly;
    q_para.query_embeddings = vec![paraphrase_emb.clone()];
    q_para.record_uses = true;
    q_para.limit = 5;
    let para_res = core.recall(&q_para, Time::from_millis(3_000)).unwrap();
    assert_eq!(para_res.items[0].event_id, allergy_id);
    let post_recall_events = core.store().read_in_order(None, 100).unwrap();
    assert!(
        post_recall_events
            .iter()
            .any(|e| e.kind == EventKind::MemoryUsed && e.caused_by.contains(&allergy_id)),
        "recall with record_uses must record MemoryUsed for paraphrased fact"
    );

    // 2. Traversal-time `live ∩ visible` filtering: high-similarity private vectors must not
    //    crowd out lower-similarity visible vectors under small `recall_vector_top_k`.
    for i in 0..10_u64 {
        let mut p_priv = Percept::minimal(
            ActorId::new("owner"),
            PlaceId::new("dm:owner"),
            Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
            Time::from_millis(4_000 + i),
            OpaquePayload::from_bytes(format!("private secret {i}").into_bytes()),
        );
        p_priv.embeddings = vec![make_256(1.0, 0.0, 0.0)];
        core.step(
            Input::Percept(Box::new(p_priv)),
            Time::from_millis(4_000 + i),
            &mut doors,
        )
        .unwrap();
    }
    let mut p_pub = Percept::minimal(
        ActorId::new("bob"),
        PlaceId::new("room:public"),
        Audience::new([ActorId::new("bob"), ActorId::new("soul")]),
        Time::from_millis(4_100),
        OpaquePayload::from_bytes(b"public visible note".to_vec()),
    );
    p_pub.embeddings = vec![make_256(0.7, 0.71, 0.0)];
    core.step(
        Input::Percept(Box::new(p_pub)),
        Time::from_millis(4_100),
        &mut doors,
    )
    .unwrap();
    let pub_id = core
        .store()
        .read_in_order(None, 200)
        .unwrap()
        .into_iter()
        .find(|e| e.payload.as_bytes() == b"public visible note")
        .unwrap()
        .id;

    let mut q_bob = RecallQuery::new(VisibleScope::new(
        Audience::new([ActorId::new("bob"), ActorId::new("soul")]),
        Some(PlaceId::new("room:public")),
    ));
    q_bob.time_mode = monoharness_core::recall::RecallTimeMode::CurrentOnly;
    q_bob.query_embeddings = vec![make_256(1.0, 0.0, 0.0)];
    let bob_res = monoharness_core::run_recall(
        core.store(),
        core.state(),
        &q_bob,
        Time::from_millis(4_200),
        &CoreConfig {
            recall_vector_top_k: 3,
            ..CoreConfig::default()
        },
    )
    .unwrap();
    assert_eq!(
        bob_res.items.iter().map(|i| i.event_id).collect::<Vec<_>>(),
        vec![pub_id],
        "traversal-time visibility filtering must prevent 10 private vectors from crowding out bob's visible vector"
    );

    // 3. Startup backfill on reopen + no resurrection for VectorReleased/faded vectors + idempotency.
    // Mark `weather_id` as VectorReleased (via Core log + release_vector) and `pub_id` as faded via fade_vectors.
    core.store_mut().release_vector(weather_id).unwrap();
    let mut release_ev = EventRecord::new_root(
        EventKind::VectorReleased,
        Time::from_millis(4_500),
        ActorId::new("core"),
        PlaceId::new("core:sleep"),
        Audience::new([ActorId::new("soul")]),
        OriginActor::new(ActorId::new("core")),
        Taint::Trusted,
        Default::default(),
        OpaquePayload::default(),
        Vec::new(),
        Some(monoharness_core::EventDetail::VectorReleased {
            event_id: weather_id,
            base_level_b: -4.0,
            fade_threshold: -3.29,
        }),
    );
    release_ev.caused_by.push(weather_id);
    core.store_mut().append(release_ev).unwrap();

    // Simulate a legacy hot.db with unindexed percepts by wiping `allergy_id` from `event_vectors`
    // and resetting `vectors_backfilled_seq` to 0, while fading `pub_id` via `fade_vectors`.
    let mut pub_trace = ActivationTrace::default();
    pub_trace.record(Time::from_millis(4_100));
    let fade_rep = core
        .store_mut()
        .fade_vectors(
            &[FadeCandidate {
                event_id: pub_id,
                trace: pub_trace,
            }],
            Time::from_millis(40 * 86_400_000),
            decay_exponent(0.5),
            DEFAULT_FADE_THRESHOLD,
        )
        .unwrap();
    assert_eq!(fade_rep.released_event_ids, vec![pub_id]);
    core.store()
        .with_hot_connection(|conn| {
            conn.execute(
                "DELETE FROM event_vectors WHERE event_id = ?1",
                [allergy_id.as_u64() as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO store_meta (key, int_val, text_val) VALUES ('vectors_backfilled_seq', 0, NULL)
                 ON CONFLICT(key) DO UPDATE SET int_val = 0",
                [],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
    drop(core);

    let reopened_store = SegmentedStore::open(store_cfg.clone()).unwrap();
    let mut reopened_core = Core::open(reopened_store, CoreConfig::default()).unwrap();

    let post_backfill_hits = reopened_core
        .store()
        .candidates_by_vector(&emb_tag, &paraphrase_emb.values, 20)
        .unwrap();
    assert!(
        post_backfill_hits.iter().any(|(id, _)| *id == allergy_id),
        "startup backfill must restore missing event_vectors row for non-faded percept"
    );
    assert!(
        post_backfill_hits.iter().all(|(id, _)| *id != weather_id),
        "VectorReleased event must NOT be resurrected by startup backfill"
    );
    assert!(
        post_backfill_hits.iter().all(|(id, _)| *id != pub_id),
        "fade_vectors event must NOT be resurrected by startup backfill"
    );

    let res_reopened = reopened_core
        .recall(
            &RecallQuery {
                record_uses: false,
                ..q_para
            },
            Time::from_millis(5_000),
        )
        .unwrap();
    assert_eq!(res_reopened.items[0].event_id, allergy_id);

    // Reopen a second time to verify idempotency.
    let count_after_first_open: i64 = reopened_core
        .store()
        .with_hot_connection(|conn| {
            Ok(conn
                .query_row("SELECT count(*) FROM event_vectors", [], |r| r.get(0))
                .unwrap())
        })
        .unwrap();
    drop(reopened_core);
    let reopened_twice = SegmentedStore::open(store_cfg).unwrap();
    let count_after_second_open: i64 = reopened_twice
        .with_hot_connection(|conn| {
            Ok(conn
                .query_row("SELECT count(*) FROM event_vectors", [], |r| r.get(0))
                .unwrap())
        })
        .unwrap();
    assert_eq!(count_after_first_open, count_after_second_open);
}

#[test]
fn e2e_segmented_store_recall_respects_vector_top_k_at_1000_memories() {
    use monoharness_protocol::VisibleScope;

    let dir = TempDir::new().unwrap();
    let store = SegmentedStore::open(StoreConfig::new(dir.path())).unwrap();
    let cfg = CoreConfig {
        recall_vector_top_k: 40,
        ..CoreConfig::default()
    };
    let mut core = Core::open(store, cfg).unwrap();
    let mut doors = NoopDoors;

    let emb_tag = tag("embeddinggemma-2", 16, "t_d");
    let aud = Audience::new([ActorId::new("alice"), ActorId::new("soul")]);
    let place = PlaceId::new("room:scale1k");

    for i in 1..=1_000_u64 {
        let mut vals = vec![0.0_f32; 16];
        vals[0] = 0.5 + (i as f32) * 0.0001;
        vals[1] = 0.5;
        let mut p = Percept::minimal(
            ActorId::new("alice"),
            place.clone(),
            aud.clone(),
            Time::from_millis(1_000 + i * 10),
            OpaquePayload::from_bytes(format!("scale memory item {i}").into_bytes()),
        );
        p.embeddings = vec![TaggedEmbedding {
            tag: emb_tag.clone(),
            values: vals,
        }];
        core.step(
            Input::Percept(Box::new(p)),
            Time::from_millis(1_000 + i * 10),
            &mut doors,
        )
        .unwrap();
    }

    let mut q_vals = vec![0.0_f32; 16];
    q_vals[0] = 1.0;
    let mut q = RecallQuery::new(VisibleScope::new(aud, Some(place)));
    q.time_mode = monoharness_core::recall::RecallTimeMode::CurrentOnly;
    q.query_embeddings = vec![TaggedEmbedding {
        tag: emb_tag,
        values: q_vals,
    }];
    q.limit = 100;

    let res = core.recall(&q, Time::from_millis(50_000)).unwrap();
    assert_eq!(
        res.items.len(),
        40,
        "SegmentedStore recall must bound vector candidates to recall_vector_top_k=40 across 1,000 visible memories"
    );
}

#[test]
fn inventory_counts_match_forget_matching_rules_across_hot_and_shards() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path());
    let mut store = SegmentedStore::open(cfg.clone()).unwrap();

    store
        .append(make_percept_record("alice", "dm", 1_000, b"a1"))
        .unwrap();
    store
        .append(make_percept_record("bob", "public", 2_000, b"b1"))
        .unwrap();
    let _shard = store
        .seal_through_seq(LogSeq::new(2), Time::from_millis(2_500))
        .unwrap()
        .unwrap();
    store
        .append(make_percept_record("alice", "dm", 3_000, b"a2"))
        .unwrap();

    let alice = [ActorId::new("alice")];
    let bob = [ActorId::new("bob")];
    assert_eq!(
        store.inventory_actor_events(&alice).unwrap(),
        2,
        "alice: 1 sealed + 1 hot"
    );
    assert_eq!(
        store.inventory_actor_events(&bob).unwrap(),
        1,
        "bob: 1 sealed"
    );
    assert_eq!(
        store.inventory_total_events().unwrap(),
        3,
        "total excludes protected config-loaded priors"
    );

    let actors = store.list_actors().unwrap();
    assert!(actors.contains(&ActorId::new("alice")), "{actors:?}");
    assert!(actors.contains(&ActorId::new("bob")), "{actors:?}");

    // Inventory agrees with what hard_forget then erases for alice.
    let report = store
        .hard_forget(&ForgetSelector::actors(
            [ActorId::new("alice")],
            Time::from_millis(5_000),
        ))
        .unwrap();
    assert_eq!(report.erased_event_ids.len(), 2);
    assert_eq!(store.inventory_actor_events(&alice).unwrap(), 0);
    assert_eq!(
        store.inventory_actor_events(&bob).unwrap(),
        1,
        "bob survives alice purge"
    );
}

#[test]
fn e2e_working_memory_persists_across_segmented_store_snapshot_and_reopen() {
    use monoharness_core::{
        CapabilityCatalogEntry, Input, ModelPurpose, NoopDoors, VerificationStatus,
    };
    use monoharness_protocol::{
        CapabilityDescriptor, CapabilityFlags, CapabilityId, CapabilitySchemaHash, Percept,
        Receipt, ReceiptOutcome, TerminationReason, ThoughtAct,
    };

    let dir = TempDir::new().unwrap();
    let store_cfg = StoreConfig::new(dir.path());
    let store = SegmentedStore::open(store_cfg.clone()).unwrap();
    let core_cfg = CoreConfig {
        sleep_min_episodes: 2,
        sleep_idle_ms: 10_000,
        max_context_bytes: 1_536,
        ..CoreConfig::default()
    };
    let mut core = Core::open(store, core_cfg.clone()).unwrap();
    let mut doors = NoopDoors;

    for (cap_id, comm, pin) in [
        ("chat.speak", true, true),
        ("workspace.edit", false, false),
        ("shell.exec", false, false),
    ] {
        core.register_capability_item(CapabilityCatalogEntry {
            descriptor: CapabilityDescriptor {
                id: CapabilityId::new(cap_id),
                description: format!("cap {cap_id}"),
                places: vec![PlaceId::new("cli:terminal")],
                flags: CapabilityFlags {
                    communicative: comm,
                    pin_static_core: pin,
                    ..CapabilityFlags::default()
                },
                typical_latency_ms: 10,
                capability_schema_hash: CapabilitySchemaHash::new(format!("h:{cap_id}")),
                sensed_effect: None,
                parameters: None,
            },
            is_static_core: pin,
            owner_signed: true,
            active: true,
            audience: Audience::new([ActorId::new("owner"), ActorId::new("soul")]),
            embedding: None,
        });
    }

    let aud = Audience::new([ActorId::new("owner"), ActorId::new("soul")]);
    let mut p1 = Percept::minimal(
        ActorId::new("owner"),
        PlaceId::new("cli:terminal"),
        aud.clone(),
        Time::from_millis(1_000),
        OpaquePayload::from_bytes(b"Refactor parser and verify tests"),
    );
    p1.addressees = vec![ActorId::new("soul")];
    let eff1 = core
        .step(
            Input::Percept(Box::new(p1)),
            Time::from_millis(1_000),
            &mut doors,
        )
        .unwrap();
    let req1 = eff1
        .iter()
        .find_map(|e| match e {
            monoharness_core::Effect::Model { plan, .. } => plan.trigger_event_id,
            _ => None,
        })
        .unwrap();

    let eff_act = core
        .step(
            Input::ModelResult {
                request_id: req1,
                acts: vec![
                    ThoughtAct::Act {
                        capability_id: CapabilityId::new("working_memory.update"),
                        places: vec![PlaceId::new("cli:terminal")],
                        people: Vec::new(),
                        payload: OpaquePayload::from_bytes(
                            br#"{"active_goal":"Refactor parser and verify tests","plan_steps":[{"step":"Edit parse.rs","status":"in_progress"},{"step":"Run cargo test","status":"pending"}],"decisions":["Keep strict schema untouched"]}"#,
                        ),
                        motivation: 4,
                        confidence_0_20: 18,
                        used_ids: Vec::new(),
                        expected: None,
                        domain: None,
                    },
                    ThoughtAct::Act {
                        capability_id: CapabilityId::new("workspace.edit"),
                        places: vec![PlaceId::new("cli:terminal")],
                        people: Vec::new(),
                        payload: OpaquePayload::from_bytes(
                            br#"{"path":"crates/reason/src/parse.rs","symbol":"parse_single_act"}"#,
                        ),
                        motivation: 4,
                        confidence_0_20: 18,
                        used_ids: Vec::new(),
                        expected: None,
                        domain: None,
                    },
                ],
            },
            Time::from_millis(1_100),
            &mut doors,
        )
        .unwrap();
    let edit_action = eff_act
        .iter()
        .find_map(|e| match e {
            monoharness_core::Effect::Dispatch(a) => Some(a.clone()),
            _ => None,
        })
        .unwrap();

    let eff_edit_rcpt = core
        .step(
            Input::Receipt(Receipt {
                action_id: edit_action.action_id,
                capability_id: CapabilityId::new("workspace.edit"),
                outcome: ReceiptOutcome::Done,
                reason_code: None,
                detail: Some("patched 5 lines".to_owned()),
                termination_reason: Some(TerminationReason::Normal),
                progress: Some(1.0),
                delivered_units: Some(1),
                h_act: None,
                timestamp_ms: Time::from_millis(1_200),
            }),
            Time::from_millis(1_200),
            &mut doors,
        )
        .unwrap();
    let req2 = eff_edit_rcpt
        .iter()
        .find_map(|e| match e {
            monoharness_core::Effect::Model { plan, .. } => plan.trigger_event_id,
            _ => None,
        })
        .unwrap();

    let eff_test_act = core
        .step(
            Input::ModelResult {
                request_id: req2,
                acts: vec![ThoughtAct::Act {
                    capability_id: CapabilityId::new("shell.exec"),
                    places: vec![PlaceId::new("cli:terminal")],
                    people: Vec::new(),
                    payload: OpaquePayload::from_bytes(
                        br#"{"command":"cargo test -p monoharness-reason"}"#,
                    ),
                    motivation: 4,
                    confidence_0_20: 18,
                    used_ids: Vec::new(),
                    expected: None,
                    domain: None,
                }],
            },
            Time::from_millis(1_300),
            &mut doors,
        )
        .unwrap();
    let test_action = eff_test_act
        .iter()
        .find_map(|e| match e {
            monoharness_core::Effect::Dispatch(a) => Some(a.clone()),
            _ => None,
        })
        .unwrap();
    core.step(
        Input::Receipt(Receipt {
            action_id: test_action.action_id,
            capability_id: CapabilityId::new("shell.exec"),
            outcome: ReceiptOutcome::Failed,
            reason_code: Some("EXIT_101".to_owned()),
            detail: Some("error[E0425]: cannot find value x in parse.rs:99".to_owned()),
            termination_reason: Some(TerminationReason::Normal),
            progress: Some(0.0),
            delivered_units: Some(0),
            h_act: None,
            timestamp_ms: Time::from_millis(1_400),
        }),
        Time::from_millis(1_400),
        &mut doors,
    )
    .unwrap();

    // Persist snapshot, then run 35 more turns in tail after snapshot.
    core.take_snapshot("snap_mid").unwrap();
    for i in 0..35u64 {
        let ts = 10_000 + i * 1_000;
        let mut pi = Percept::minimal(
            ActorId::new("owner"),
            PlaceId::new("cli:terminal"),
            aud.clone(),
            Time::from_millis(ts),
            OpaquePayload::from_bytes(format!("turn {i} check").as_bytes()),
        );
        pi.addressees = vec![ActorId::new("soul")];
        let _ = core
            .step(
                Input::Percept(Box::new(pi)),
                Time::from_millis(ts),
                &mut doors,
            )
            .unwrap();
    }
    drop(core);

    // Reopen SegmentedStore + Core and verify structured working memory survives intact.
    let reopened_store = SegmentedStore::open(store_cfg).unwrap();
    let mut reopened = Core::open(reopened_store, core_cfg).unwrap();
    let wm = &reopened.state().working_memory[&PlaceId::new("cli:terminal")];
    assert_eq!(
        wm.active_goal.as_deref(),
        Some("Refactor parser and verify tests")
    );
    assert_eq!(wm.touched_artifacts[0].path, "crates/reason/src/parse.rs");
    assert_eq!(wm.verification_state[0].status, VerificationStatus::Failed);
    assert!(
        wm.verification_state[0]
            .error_trace
            .as_deref()
            .is_some_and(|e| e.contains("error[E0425]"))
    );

    // Next turn's ContextPlan includes [WORKING_MEMORY] despite tight budget and 35+ turns.
    let mut p_post = Percept::minimal(
        ActorId::new("owner"),
        PlaceId::new("cli:terminal"),
        aud,
        Time::from_millis(90_000),
        OpaquePayload::from_bytes(b"What failed?"),
    );
    p_post.addressees = vec![ActorId::new("soul")];
    // The last message before the restart gets its answer first, or the next one would join it.
    for _ in 0..12 {
        let asked: Vec<_> = reopened
            .state()
            .active_wake_snapshots
            .keys()
            .copied()
            .collect();
        for request_id in asked {
            let silence = Input::ModelResult {
                request_id,
                acts: Vec::new(),
            };
            reopened
                .step(silence, Time::from_millis(80_000), &mut doors)
                .unwrap();
        }
    }
    let eff_post = reopened
        .step(
            Input::Percept(Box::new(p_post)),
            Time::from_millis(90_000),
            &mut doors,
        )
        .unwrap();
    let post_plan = eff_post
        .iter()
        .find_map(|e| match e {
            monoharness_core::Effect::Model {
                purpose: ModelPurpose::Reason,
                plan,
            } => Some(plan),
            _ => None,
        })
        .unwrap();
    assert!(post_plan.sections.working_memory.is_some());

    // FTS5 also indexed the working memory summary event.
    let fts_hits = reopened
        .store()
        .candidates_by_query_text("E0425 parse.rs", None, 10)
        .unwrap();
    assert!(!fts_hits.is_empty());
}

#[test]
fn sealed_file_checked() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path().join("store_data"));
    let mut store = SegmentedStore::open(cfg.clone()).unwrap();
    for i in 1..=4_u64 {
        let rec = make_percept_record(
            "alice",
            "room:seal",
            i * 1_000,
            format!("sealed message {i}").as_bytes(),
        );
        store.append(rec).unwrap();
    }
    let shard = store
        .seal_through_seq(LogSeq::new(3), Time::from_millis(5_000))
        .unwrap()
        .expect("shard created");
    drop(store);

    // Append a trailing byte to the sealed shard file so SQLite stays readable
    // unless the recorded blake3 checksum is verified before reading.
    let shard_path = shard.path(&cfg.shards_dir());
    let mut perms = fs::metadata(&shard_path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)] // a private temporary file
    perms.set_readonly(false);
    fs::set_permissions(&shard_path, perms).unwrap();
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(&shard_path)
        .unwrap();
    f.write_all(b"X").unwrap();
    drop(f);

    let reopened = SegmentedStore::open(cfg).unwrap();
    let err = reopened
        .read_in_order(None, 100)
        .expect_err("damaged sealed shard must fail verification on first read");
    let msg = err.to_string();
    assert!(
        msg.contains(&shard.shard_id) || msg.contains(&shard.file_name),
        "expected error to name damaged shard '{}', got: {msg}",
        shard.shard_id
    );
}

#[test]
fn place_tail_uses_index_filters_kinds_and_crosses_shards() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path().join("place_tail_data"));
    let mut store = SegmentedStore::open(cfg).expect("open store");
    let place_a = PlaceId::new("web:a");
    let place_b = PlaceId::new("web:b");
    let actor = ActorId::new("owner");
    let aud = Audience::new([actor.clone()]);

    for i in 1..=30u64 {
        let place = if i % 3 == 0 { &place_a } else { &place_b };
        let kind = if i % 5 == 0 {
            EventKind::Decision
        } else if i % 2 == 0 {
            EventKind::Action
        } else {
            EventKind::Percept
        };
        let mut rec = EventRecord::new_root(
            kind,
            Time::from_millis(i * 100),
            actor.clone(),
            place.clone(),
            aud.clone(),
            OriginActor::new(actor.clone()),
            Taint::Trusted,
            NumericFeatures::default(),
            OpaquePayload::from_bytes(format!("ev-{i}").as_bytes()),
            Vec::new(),
            None,
        );
        rec.id = EventId::new(i);
        store.append(rec).expect("append");
    }

    assert_eq!(store.last_seq().expect("last_seq"), LogSeq::new(30));

    // Seal the first half into a read-only shard so read_place_tail spans shard + hot.db.
    store
        .seal_through_seq(LogSeq::new(15), Time::from_millis(2000))
        .expect("seal");

    let kinds = [EventKind::Percept, EventKind::Action];
    let tail = store
        .read_place_tail(&place_a, &kinds, None, 4)
        .expect("read tail");
    let seqs: Vec<u64> = tail.iter().map(|r| r.seq.as_u64()).collect();
    assert_eq!(
        seqs,
        vec![18, 21, 24, 27],
        "ascending order, Decision 30 excluded"
    );

    let before_21 = store
        .read_place_tail(&place_a, &kinds, Some(LogSeq::new(21)), 5)
        .expect("read before 21");
    let before_seqs: Vec<u64> = before_21.iter().map(|r| r.seq.as_u64()).collect();
    assert_eq!(
        before_seqs,
        vec![3, 6, 9, 12, 18],
        "must cross shard boundary in ascending seq order"
    );

    let plan: String = store
        .with_hot_connection(|conn| {
            let mut stmt = conn
                .prepare(
                    "EXPLAIN QUERY PLAN SELECT seq, raw_bytes FROM events
                     WHERE place = ?1 AND kind_code IN (1, 7) AND seq < ?2
                     ORDER BY seq DESC LIMIT 16",
                )
                .expect("prepare explain");
            let lines: Vec<String> = stmt
                .query_map(rusqlite::params!["web:a", 25i64], |r| r.get::<_, String>(3))
                .expect("query explain")
                .map(|r| r.expect("row"))
                .collect();
            Ok(lines.join(" | "))
        })
        .expect("explain");
    assert!(
        plan.contains("idx_events_place_seq"),
        "expected query plan to use idx_events_place_seq, got: {plan}"
    );
}

#[test]
fn a_store_opened_to_read_shows_the_newest_events_and_changes_no_file() {
    let dir = TempDir::new().unwrap();
    let cfg = StoreConfig::new(dir.path());
    let mut writer = SegmentedStore::open(cfg.clone()).unwrap();
    writer
        .append(make_percept_record("ani", "room", 1, b"first"))
        .unwrap();
    let main_file = std::fs::read(cfg.hot_db_path()).unwrap();

    let mut reader = SegmentedStore::open_to_read(cfg.clone()).unwrap();
    assert_eq!(reader.read_in_order(None, 10).unwrap().len(), 1);
    writer
        .append(make_percept_record("ani", "room", 2, b"second"))
        .unwrap();
    assert_eq!(reader.read_in_order(None, 10).unwrap().len(), 2);
    assert!(
        reader
            .append(make_percept_record("ani", "room", 3, b"third"))
            .is_err()
    );
    drop(reader);
    assert_eq!(std::fs::read(cfg.hot_db_path()).unwrap(), main_file);

    drop(writer);
    let closed = SegmentedStore::open_to_read(cfg).unwrap();
    assert_eq!(closed.last_seq().unwrap().as_u64(), 2);
    assert!(SegmentedStore::open_to_read(StoreConfig::new(dir.path().join("none"))).is_err());
}
