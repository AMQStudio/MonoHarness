//! Targeted hardening tests covering multi-root sets, move conflicts on both paths,
//! mode preservation, restore locking, real partial-error recovery, concurrent writes,
//! incremental 5,000-file snapshots, owner-only blob permissions, partial skips,
//! oversized created-file undo, and failed/stopped/background shell commands.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use monoharness_workspace::changes::{
    ChangeError, ChangeKind, ChangesStore, acquire_folder_write_lock,
};
use monoharness_workspace::config::WorkspaceConfig;
use monoharness_workspace::waist2_io::{
    ActionExecuteParams, ActionId, ActorId, Audience, BodyHandler, CapabilityId, MetaValue,
    OpaquePayload, PlaceId, Receipt, ReceiptOutcome, Waist2Headers,
};
use monoharness_workspace::{DEFAULT_PLACE_ID, WorkspaceBody};
use serde_json::{Value, json};
use tempfile::TempDir;

fn exec_raw(
    body: &WorkspaceBody,
    action_id: &str,
    task_id: &str,
    cap: &str,
    actor: &str,
    payload: Value,
) -> Receipt {
    let mut cloned = body.clone();
    let mut headers = Waist2Headers::new(format!("k-{action_id}"));
    headers
        .meta
        .insert("task_id".to_owned(), MetaValue::String(task_id.to_owned()));
    cloned
        .execute(ActionExecuteParams {
            headers,
            action_id: ActionId::new(action_id),
            capability_id: CapabilityId::new(cap),
            places: vec![PlaceId::new(DEFAULT_PLACE_ID)],
            audience: Audience::new(vec![ActorId::new(actor)]),
            payload: OpaquePayload::from_bytes(serde_json::to_vec(&payload).unwrap()),
            h_act: None,
            timeout_ms: None,
        })
        .expect("execute ok")
        .receipt
        .expect("receipt present")
}

fn exec_ok(
    body: &WorkspaceBody,
    action_id: &str,
    task_id: &str,
    cap: &str,
    actor: &str,
    payload: Value,
) -> Value {
    let r = exec_raw(body, action_id, task_id, cap, actor, payload);
    assert_eq!(
        r.outcome,
        ReceiptOutcome::Done,
        "cap {cap} failed: {:?} {:?}",
        r.reason_code,
        r.detail
    );
    serde_json::from_str(r.detail.as_deref().unwrap_or("{}")).unwrap()
}

fn parse_err(r: &Receipt) -> Value {
    assert_ne!(r.outcome, ReceiptOutcome::Done, "expected error receipt");
    serde_json::from_str(r.detail.as_deref().unwrap_or("{}")).unwrap()
}

/// (1) A task writing in two different roots keeps each file under its own root and restores both.
#[test]
fn multi_root_task_records_and_restores_each_folder_separately() {
    let tmp = TempDir::new().unwrap();
    let root_a = tmp.path().join("folder_a");
    let root_b = tmp.path().join("folder_b");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    fs::write(root_a.join("note.txt"), "orig-a").unwrap();
    fs::write(root_b.join("note.txt"), "orig-b").unwrap();

    let store = ChangesStore::new(&state, 10 * 1024 * 1024, 1024 * 1024);
    let ba = store.capture_file(&root_a.join("note.txt")).unwrap();
    fs::write(root_a.join("note.txt"), "new-a").unwrap();
    let aa = store.capture_file(&root_a.join("note.txt")).unwrap();
    store
        .record_change(
            "t_multi",
            "alice",
            &root_a,
            "note.txt",
            None,
            ChangeKind::Changed,
            ba,
            aa,
            1,
        )
        .unwrap();

    let bb = store.capture_file(&root_b.join("note.txt")).unwrap();
    fs::write(root_b.join("note.txt"), "new-b").unwrap();
    let ab = store.capture_file(&root_b.join("note.txt")).unwrap();
    store
        .record_change(
            "t_multi",
            "alice",
            &root_b,
            "note.txt",
            None,
            ChangeKind::Changed,
            bb,
            ab,
            2,
        )
        .unwrap();

    let desc = store.describe("t_multi").unwrap();
    assert_eq!(desc["files"].as_array().unwrap().len(), 2);

    store.restore("t_multi", &[], 3).unwrap();
    assert_eq!(
        fs::read_to_string(root_a.join("note.txt")).unwrap(),
        "orig-a"
    );
    assert_eq!(
        fs::read_to_string(root_b.join("note.txt")).unwrap(),
        "orig-b"
    );

    store.reapply("t_multi", &[], 4).unwrap();
    assert_eq!(
        fs::read_to_string(root_a.join("note.txt")).unwrap(),
        "new-a"
    );
    assert_eq!(
        fs::read_to_string(root_b.join("note.txt")).unwrap(),
        "new-b"
    );
}

/// (2) Move conflict detection checks BOTH old and new paths on restore and reapply.
#[test]
fn move_conflict_checks_both_old_and_new_paths() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("folder");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("old.txt"), "moved-content").unwrap();

    let store = ChangesStore::new(&state, 10 * 1024 * 1024, 1024 * 1024);
    let before = store.capture_file(&root.join("old.txt")).unwrap();
    fs::rename(root.join("old.txt"), root.join("new.txt")).unwrap();
    let after = store.capture_file(&root.join("new.txt")).unwrap();
    store
        .record_change(
            "t_mv",
            "alice",
            &root,
            "new.txt",
            Some("old.txt"),
            ChangeKind::Moved,
            before,
            after,
            1,
        )
        .unwrap();

    // Put an unrelated file at old.txt -> restore must refuse with conflict!
    fs::write(root.join("old.txt"), "intruder-at-old").unwrap();
    let err = store.restore("t_mv", &[], 2).unwrap_err();
    assert!(matches!(err, ChangeError::Conflict { .. }), "got {err:?}");
    assert_eq!(
        fs::read_to_string(root.join("old.txt")).unwrap(),
        "intruder-at-old"
    );
    assert_eq!(
        fs::read_to_string(root.join("new.txt")).unwrap(),
        "moved-content"
    );

    // Force allows restore.
    store.restore("t_mv", &["new.txt".to_owned()], 3).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("old.txt")).unwrap(),
        "moved-content"
    );
    assert!(!root.join("new.txt").exists());

    // Put an unrelated file at new.txt -> reapply must refuse with conflict!
    fs::write(root.join("new.txt"), "intruder-at-new").unwrap();
    let err2 = store.reapply("t_mv", &[], 4).unwrap_err();
    assert!(matches!(err2, ChangeError::Conflict { .. }), "got {err2:?}");
    assert_eq!(
        fs::read_to_string(root.join("new.txt")).unwrap(),
        "intruder-at-new"
    );
    assert_eq!(
        fs::read_to_string(root.join("old.txt")).unwrap(),
        "moved-content"
    );
}

/// (3) Restored executable script keeps its Unix mode bits.
#[cfg(unix)]
#[test]
fn restore_preserves_file_mode() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("folder");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    let script = root.join("run.sh");
    fs::write(&script, "#!/bin/sh\necho old\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let store = ChangesStore::new(&state, 10 * 1024 * 1024, 1024 * 1024);
    let before = store.capture_file(&script).unwrap();
    fs::write(&script, "#!/bin/sh\necho new\n").unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
    let after = store.capture_file(&script).unwrap();
    store
        .record_change(
            "t_mode",
            "alice",
            &root,
            "run.sh",
            None,
            ChangeKind::Changed,
            before,
            after,
            1,
        )
        .unwrap();

    store.restore("t_mode", &[], 2).unwrap();
    let mode = fs::metadata(&script).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755, "executable mode must be restored");
}

/// (4) changes.restore acquires the folder write lock and refuses while another writer holds it.
#[test]
fn restore_takes_folder_write_lock() {
    let tmp = TempDir::new().unwrap();
    let ws_root = tmp.path().join("ws");
    let state = tmp.path().join("state");
    let body = WorkspaceBody::with_config(WorkspaceConfig::default())
        .with_workspace_root(&ws_root)
        .with_state_dir(Some(&state));
    exec_ok(
        &body,
        "w1",
        "t_lock",
        "workspace.write",
        "alice",
        json!({ "path": "f.txt", "text": "hello" }),
    );
    let lock_root = state.parent().unwrap();
    let guard = acquire_folder_write_lock(lock_root, &ws_root.join("alice")).unwrap();
    let r = exec_raw(
        &body,
        "res1",
        "t_lock",
        "changes.restore",
        "alice",
        json!({ "task_id": "t_lock" }),
    );
    assert_eq!(r.reason_code.as_deref(), Some("ERR_FOLDER_BUSY"));
    drop(guard);
    exec_ok(
        &body,
        "res2",
        "t_lock",
        "changes.restore",
        "alice",
        json!({ "task_id": "t_lock" }),
    );
}

/// (5) Real error mid-restore leaves Partial, and retry finishes remaining files without conflict.
#[cfg(unix)]
#[test]
fn real_error_mid_restore_leaves_partial_and_retry_finishes() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("folder");
    let sub = root.join("locked_sub");
    let state = tmp.path().join("state");
    fs::create_dir_all(&sub).unwrap();
    fs::write(root.join("a.txt"), "a0").unwrap();
    fs::write(sub.join("b.txt"), "b0").unwrap();

    let store = ChangesStore::new(&state, 10 * 1024 * 1024, 1024 * 1024);
    let ba = store.capture_file(&root.join("a.txt")).unwrap();
    let bb = store.capture_file(&sub.join("b.txt")).unwrap();
    fs::write(root.join("a.txt"), "a1").unwrap();
    fs::write(sub.join("b.txt"), "b1").unwrap();
    let aa = store.capture_file(&root.join("a.txt")).unwrap();
    let ab = store.capture_file(&sub.join("b.txt")).unwrap();
    store
        .record_change(
            "t_part",
            "alice",
            &root,
            "a.txt",
            None,
            ChangeKind::Changed,
            ba,
            aa,
            1,
        )
        .unwrap();
    store
        .record_change(
            "t_part",
            "alice",
            &root,
            "locked_sub/b.txt",
            None,
            ChangeKind::Changed,
            bb,
            ab,
            2,
        )
        .unwrap();

    // Make locked_sub read-only so writing b.txt fails with EACCES after a.txt succeeds.
    // Skip gracefully if running as root where chmod 0555 does not block writes.
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).unwrap();
    let probe = fs::write(sub.join(".probe"), b"x");
    if probe.is_ok() {
        let _ = fs::remove_file(sub.join(".probe"));
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }

    let err = store.restore("t_part", &[], 3).unwrap_err();
    assert!(
        matches!(err, ChangeError::PartialCrash { .. }),
        "expected PartialCrash, got {err:?}"
    );
    let desc = store.describe("t_part").unwrap();
    assert_eq!(desc["state"], "partial");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a0");
    assert_eq!(fs::read_to_string(sub.join("b.txt")).unwrap(), "b1");

    // Fix permission and retry -> a.txt already matches a0 (no conflict), b.txt restores to b0.
    fs::set_permissions(&sub, fs::Permissions::from_mode(0o755)).unwrap();
    let done = store.restore("t_part", &[], 4).unwrap();
    assert_eq!(done["state"], "restored");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a0");
    assert_eq!(fs::read_to_string(sub.join("b.txt")).unwrap(), "b0");
}

/// (6) Concurrent record_change calls from multiple threads never lose a record.
#[test]
fn concurrent_records_never_lose_entries() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("folder");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    let store = Arc::new(ChangesStore::new(&state, 10 * 1024 * 1024, 1024 * 1024));

    let mut handles = Vec::new();
    for i in 0..16 {
        let st = Arc::clone(&store);
        let r = root.clone();
        handles.push(thread::spawn(move || {
            let name = format!("f_{i}.txt");
            let p = r.join(&name);
            fs::write(&p, format!("content-{i}")).unwrap();
            let after = st.capture_file(&p).unwrap();
            st.record_change(
                "t_conc",
                "alice",
                &r,
                &name,
                None,
                ChangeKind::Created,
                None,
                after,
                i as u64,
            )
            .unwrap();
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let desc = store.describe("t_conc").unwrap();
    assert_eq!(
        desc["files"].as_array().unwrap().len(),
        16,
        "all 16 concurrent records must survive"
    );
}

/// (7 & 8) 5,000-file incremental snapshot reads only 1 changed file, and blobs dir is 0700/0600.
#[test]
fn incremental_snapshot_5000_files_nested_gitignore_and_owner_only_perms() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("big_repo");
    let state = tmp.path().join("state");
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
    fs::write(root.join("node_modules/pkg/skip.js"), "ignored").unwrap();
    fs::write(root.join("sub/.gitignore"), "*.tmp\n").unwrap();
    fs::write(root.join("sub/ignored.tmp"), "skip-me").unwrap();

    for i in 0..5000 {
        let p = root.join(format!("file_{i:04}.txt"));
        fs::write(&p, format!("line-{i}\n")).unwrap();
    }

    let store = ChangesStore::new(&state, 50 * 1024 * 1024, 1024 * 1024);
    let t0 = Instant::now();
    let snap1 = store.snapshot_dir(&root).unwrap();
    let d1 = t0.elapsed();
    assert!(!snap1.entries.contains_key("node_modules/pkg/skip.js"));
    assert!(!snap1.entries.contains_key("sub/ignored.tmp"));

    // Modify exactly one file and ensure mtime differs.
    thread::sleep(Duration::from_millis(15));
    fs::write(root.join("file_0007.txt"), "line-7-modified\n").unwrap();

    let t1 = Instant::now();
    let _snap2 = store.snapshot_dir(&root).unwrap();
    let d2 = t1.elapsed();
    eprintln!(
        "5000-file snapshot timing: first={d1:?}, second={d2:?}, second_reads={}",
        store.last_snapshot_reads()
    );
    assert_eq!(
        store.last_snapshot_reads(),
        1,
        "second snapshot must read only the 1 changed file"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let changes_mode = fs::metadata(state.join("changes"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(changes_mode, 0o700, "changes dir must be owner-only");
        let blobs_mode = fs::metadata(state.join("changes/blobs"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(blobs_mode, 0o700, "blobs dir must be owner-only");
    }
}

/// (9) One un-restorable file is skipped while others restore; oversized Created file can be undone by delete.
#[test]
fn partial_skip_and_oversized_created_file_undo() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("folder");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("good.txt"), "good-0").unwrap();
    fs::write(root.join("big_mod.bin"), vec![1u8; 200]).unwrap();

    let store = ChangesStore::new(&state, 1024 * 1024, 100);
    let g_before = store.capture_file(&root.join("good.txt")).unwrap();
    let bm_before = store.capture_file(&root.join("big_mod.bin")).unwrap();
    fs::write(root.join("good.txt"), "good-1").unwrap();
    fs::write(root.join("big_mod.bin"), vec![2u8; 210]).unwrap();
    fs::write(root.join("big_created.bin"), vec![3u8; 250]).unwrap();
    let g_after = store.capture_file(&root.join("good.txt")).unwrap();
    let bm_after = store.capture_file(&root.join("big_mod.bin")).unwrap();
    let bc_after = store.capture_file(&root.join("big_created.bin")).unwrap();

    store
        .record_change(
            "t_skip",
            "alice",
            &root,
            "good.txt",
            None,
            ChangeKind::Changed,
            g_before,
            g_after,
            1,
        )
        .unwrap();
    store
        .record_change(
            "t_skip",
            "alice",
            &root,
            "big_mod.bin",
            None,
            ChangeKind::Changed,
            bm_before,
            bm_after,
            2,
        )
        .unwrap();
    store
        .record_change(
            "t_skip",
            "alice",
            &root,
            "big_created.bin",
            None,
            ChangeKind::Created,
            None,
            bc_after,
            3,
        )
        .unwrap();

    let res = store.restore("t_skip", &[], 4).unwrap();
    let restored = res["restored"].as_array().unwrap();
    let skipped = res["skipped"].as_array().unwrap();
    assert!(restored.iter().any(|v| v == "good.txt"));
    assert!(restored.iter().any(|v| v == "big_created.bin"));
    assert!(skipped.iter().any(|s| s["path"] == "big_mod.bin"));
    assert_eq!(fs::read_to_string(root.join("good.txt")).unwrap(), "good-0");
    assert!(!root.join("big_created.bin").exists());
}

/// (10) Failed/stopped shell commands still record diffs; background commands report running=true and 409 still_running.
#[cfg(unix)]
#[test]
fn shell_failure_and_background_running_guard() {
    let tmp = TempDir::new().unwrap();
    let ws_root = tmp.path().join("ws");
    let state = tmp.path().join("state");
    let body = WorkspaceBody::with_config(WorkspaceConfig::default())
        .with_workspace_root(&ws_root)
        .with_state_dir(Some(&state));

    // Failing command that writes a file before exiting non-zero.
    exec_ok(
        &body,
        "sh_fail",
        "t_fail",
        "workspace.run",
        "alice",
        json!({ "command": "echo partial > side_effect.txt && exit 7" }),
    );
    let fail_desc = exec_ok(
        &body,
        "sh_fail_list",
        "t_fail",
        "changes.list",
        "alice",
        json!({ "task_id": "t_fail" }),
    );
    assert!(
        fail_desc["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "side_effect.txt")
    );

    // Background command: running=true, restore returns still_running until exit, then diff appears.
    exec_ok(
        &body,
        "sh_bg",
        "t_bg",
        "workspace.run",
        "alice",
        json!({ "command": "sleep 0.5 && echo done > bg_out.txt", "bg": true }),
    );
    let bg_mid = exec_ok(
        &body,
        "sh_bg_mid",
        "t_bg",
        "changes.list",
        "alice",
        json!({ "task_id": "t_bg" }),
    );
    assert_eq!(bg_mid["running"], true);
    let busy = exec_raw(
        &body,
        "sh_bg_res",
        "t_bg",
        "changes.restore",
        "alice",
        json!({ "task_id": "t_bg" }),
    );
    assert_eq!(parse_err(&busy)["error"], "still_running");

    // Wait for background job to finish.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut finished = false;
    while Instant::now() < deadline {
        let d = exec_ok(
            &body,
            "sh_bg_poll",
            "t_bg",
            "changes.list",
            "alice",
            json!({ "task_id": "t_bg" }),
        );
        if d["running"] == false {
            assert!(
                d["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|f| f["path"] == "bg_out.txt")
            );
            finished = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(finished, "background job must finish and clear running");
}

#[allow(dead_code)]
fn _unused(_p: &Path) {}
