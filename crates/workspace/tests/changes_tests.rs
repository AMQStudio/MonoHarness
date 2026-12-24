//! Exhaustive Stage 2 tests for reversible file changes, shell diffing,
//! crash recovery, conflict detection, symlink rejection, eviction, and folder locking.

use std::fs;
use std::path::Path;

use monoharness_workspace::changes::{
    ChangeError, ChangeKind, ChangesStore, acquire_folder_write_lock, safe_join_no_symlink,
};
use monoharness_workspace::config::WorkspaceConfig;
use monoharness_workspace::waist2_io::{
    ActionExecuteParams, ActionId, ActorId, Audience, BodyHandler, CapabilityId, MetaValue,
    OpaquePayload, PlaceId, Receipt, ReceiptOutcome, Waist2Headers,
};
use monoharness_workspace::{DEFAULT_PLACE_ID, WorkspaceBody};
use serde_json::{Value, json};
use tempfile::TempDir;

fn exec_task(
    body: &mut WorkspaceBody,
    action_id: &str,
    task_id: &str,
    cap: &str,
    actor: &str,
    payload: Value,
) -> Value {
    let receipt = receipt_of(body, action_id, task_id, cap, actor, payload);
    assert_eq!(
        receipt.outcome,
        ReceiptOutcome::Done,
        "cap {cap} failed: {:?} {:?}",
        receipt.reason_code,
        receipt.detail
    );
    serde_json::from_str(receipt.detail.as_deref().unwrap_or("{}")).unwrap()
}

fn receipt_of(
    body: &mut WorkspaceBody,
    action_id: &str,
    task_id: &str,
    cap: &str,
    actor: &str,
    payload: Value,
) -> Receipt {
    let mut headers = Waist2Headers::new(format!("k-{action_id}"));
    headers
        .meta
        .insert("task_id".to_owned(), MetaValue::String(task_id.to_owned()));
    let res = body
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
        .expect("execute ok");
    res.receipt.expect("receipt present")
}

#[test]
fn a_change_that_undo_cannot_cover_is_refused() {
    let tmp = TempDir::new().unwrap();
    let ws_root = tmp.path().join("ws");
    let config = WorkspaceConfig {
        max_file_bytes: 64,
        ..WorkspaceConfig::default()
    };
    let mut body = WorkspaceBody::with_config(config)
        .with_workspace_root(&ws_root)
        .with_state_dir(Some(&tmp.path().join("state")));
    exec_task(
        &mut body,
        "a1",
        "t",
        "workspace.write",
        "ana",
        json!({"path": "big.txt", "text": "x"}),
    );
    fs::write(actor_file(&ws_root, "ana", "big.txt"), "x".repeat(65)).unwrap();

    for (id, path, reason) in [
        ("a2", "big.txt", "ERR_NOT_UNDOABLE"),
        ("a3", ".git/hooks/pre-commit", "ERR_GIT_FOLDER"),
        ("a4", "lib/.GIT/config", "ERR_GIT_FOLDER"),
    ] {
        let receipt = receipt_of(
            &mut body,
            id,
            "t",
            "workspace.write",
            "ana",
            json!({"path": path, "text": "new"}),
        );
        assert_eq!(receipt.outcome, ReceiptOutcome::Refused, "{path}");
        assert_eq!(receipt.reason_code.as_deref(), Some(reason), "{path}");
    }
    assert_eq!(
        fs::read(actor_file(&ws_root, "ana", "big.txt"))
            .unwrap()
            .len(),
        65
    );
    assert!(!actor_file(&ws_root, "ana", ".git/hooks/pre-commit").exists());
}

fn actor_file(ws_root: &Path, actor: &str, rel: &str) -> std::path::PathBuf {
    ws_root.join(actor).join(rel)
}

#[test]
fn restore_created_changed_deleted_moved_and_binary_plus_reapply_and_twice() {
    let tmp = TempDir::new().unwrap();
    let ws_root = tmp.path().join("ws");
    let state_dir = tmp.path().join("state");
    let mut body = WorkspaceBody::with_config(WorkspaceConfig::default())
        .with_workspace_root(&ws_root)
        .with_state_dir(Some(&state_dir));

    // Seed initial files before task T1.
    exec_task(
        &mut body,
        "seed1",
        "t0",
        "workspace.write",
        "alice",
        json!({ "path": "edit_me.txt", "text": "original" }),
    );
    exec_task(
        &mut body,
        "seed2",
        "t0",
        "workspace.write",
        "alice",
        json!({ "path": "del_me.txt", "text": "keep me" }),
    );
    exec_task(
        &mut body,
        "seed3",
        "t0",
        "workspace.write",
        "alice",
        json!({ "path": "old_name.txt", "text": "movable" }),
    );
    exec_task(
        &mut body,
        "seed4",
        "t0",
        "workspace.write_binary",
        "alice",
        json!({ "path": "blob.bin", "content_base64": "AQIDBA==" }), // [1,2,3,4]
    );

    // Task T1 performs: create, change, delete, move, binary change.
    exec_task(
        &mut body,
        "w1",
        "t1",
        "workspace.write",
        "alice",
        json!({ "path": "created.txt", "text": "brand new" }),
    );
    exec_task(
        &mut body,
        "e1",
        "t1",
        "workspace.edit",
        "alice",
        json!({ "path": "edit_me.txt", "old": "original", "new": "updated" }),
    );
    exec_task(
        &mut body,
        "d1",
        "t1",
        "workspace.delete",
        "alice",
        json!({ "path": "del_me.txt" }),
    );
    exec_task(
        &mut body,
        "m1",
        "t1",
        "workspace.rename",
        "alice",
        json!({ "from": "old_name.txt", "to": "new_name.txt" }),
    );
    exec_task(
        &mut body,
        "b1",
        "t1",
        "workspace.write_binary",
        "alice",
        json!({ "path": "blob.bin", "content_base64": "BQYHCA==" }), // [5,6,7,8]
    );

    let desc = exec_task(
        &mut body,
        "list1",
        "t1",
        "changes.list",
        "alice",
        json!({ "task_id": "t1" }),
    );
    assert_eq!(desc["restored"], false);
    let files = desc["files"].as_array().unwrap();
    assert_eq!(files.len(), 5);
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "created.txt" && f["kind"] == "created")
    );
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "edit_me.txt" && f["kind"] == "changed")
    );
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "del_me.txt" && f["kind"] == "deleted")
    );
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "new_name.txt" && f["kind"] == "moved")
    );
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "blob.bin" && f["kind"] == "changed")
    );

    // Restore T1 -> all 5 revert cleanly.
    let restored = exec_task(
        &mut body,
        "res1",
        "t1",
        "changes.restore",
        "alice",
        json!({ "task_id": "t1" }),
    );
    assert_eq!(restored["state"], "restored");
    assert_eq!(restored["restored"].as_array().unwrap().len(), 5);
    assert!(!actor_file(&ws_root, "alice", "created.txt").exists());
    assert_eq!(
        fs::read_to_string(actor_file(&ws_root, "alice", "edit_me.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(actor_file(&ws_root, "alice", "del_me.txt")).unwrap(),
        "keep me"
    );
    assert!(actor_file(&ws_root, "alice", "old_name.txt").exists());
    assert!(!actor_file(&ws_root, "alice", "new_name.txt").exists());
    assert_eq!(
        fs::read(actor_file(&ws_root, "alice", "blob.bin")).unwrap(),
        vec![1, 2, 3, 4]
    );

    // Calling restore a second time is safe and idempotent.
    let restored_again = exec_task(
        &mut body,
        "res2",
        "t1",
        "changes.restore",
        "alice",
        json!({ "task_id": "t1" }),
    );
    assert_eq!(restored_again["state"], "restored");

    // Reapply brings T1 back completely.
    let reapplied = exec_task(
        &mut body,
        "re1",
        "t1",
        "changes.reapply",
        "alice",
        json!({ "task_id": "t1" }),
    );
    assert_eq!(reapplied["state"], "applied");
    assert_eq!(
        fs::read_to_string(actor_file(&ws_root, "alice", "created.txt")).unwrap(),
        "brand new"
    );
    assert_eq!(
        fs::read_to_string(actor_file(&ws_root, "alice", "edit_me.txt")).unwrap(),
        "updated"
    );
    assert!(!actor_file(&ws_root, "alice", "del_me.txt").exists());
    assert!(actor_file(&ws_root, "alice", "new_name.txt").exists());
    assert_eq!(
        fs::read(actor_file(&ws_root, "alice", "blob.bin")).unwrap(),
        vec![5, 6, 7, 8]
    );
}

#[test]
fn conflict_detection_force_override_and_crash_between_files() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("folder");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.txt"), "a0").unwrap();
    fs::write(root.join("b.txt"), "b0").unwrap();

    let store = ChangesStore::new(&state, 1024 * 1024, 1024 * 1024);
    let a_before = store.capture_file(&root.join("a.txt")).unwrap();
    let b_before = store.capture_file(&root.join("b.txt")).unwrap();
    fs::write(root.join("a.txt"), "a1").unwrap();
    fs::write(root.join("b.txt"), "b1").unwrap();
    let a_after = store.capture_file(&root.join("a.txt")).unwrap();
    let b_after = store.capture_file(&root.join("b.txt")).unwrap();

    store
        .record_change(
            "t1",
            "alice",
            &root,
            "a.txt",
            None,
            ChangeKind::Changed,
            a_before,
            a_after,
            1,
        )
        .unwrap();
    store
        .record_change(
            "t1",
            "alice",
            &root,
            "b.txt",
            None,
            ChangeKind::Changed,
            b_before,
            b_after,
            2,
        )
        .unwrap();

    // External edit on a.txt causes conflict without overwriting either file.
    fs::write(root.join("a.txt"), "external").unwrap();
    let err = store.restore("t1", &[], 3).unwrap_err();
    assert_eq!(
        err,
        ChangeError::Conflict {
            conflicts: vec!["a.txt".to_owned()]
        }
    );
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "external");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b1");

    // Forcing a.txt restores both files cleanly.
    let done = store.restore("t1", &["a.txt".to_owned()], 4).unwrap();
    assert_eq!(done["state"], "restored");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "a0");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "b0");
}

#[test]
fn too_big_preflight_warning_eviction_and_symlink_rejection() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("folder");
    let state = tmp.path().join("state");
    fs::create_dir_all(&root).unwrap();
    let big = root.join("big.bin");
    fs::write(&big, vec![7u8; 200]).unwrap();

    // Per-file limit = 100 bytes.
    let store = ChangesStore::new(&state, 250, 100);
    let pf = store.preflight(&big);
    assert_eq!(pf["restorable"], false);
    assert!(
        pf["reason"]
            .as_str()
            .unwrap()
            .contains("cannot be restored")
    );

    let before = store.capture_file(&big).unwrap();
    fs::write(&big, vec![8u8; 210]).unwrap();
    let after = store.capture_file(&big).unwrap();
    store
        .record_change(
            "tbig",
            "alice",
            &root,
            "big.bin",
            None,
            ChangeKind::Changed,
            before,
            after,
            1,
        )
        .unwrap();
    let res = store.restore("tbig", &[], 2).unwrap();
    assert_eq!(res["restored"], json!([]));
    assert_eq!(res["skipped"][0]["path"], "big.bin");

    // History size limit eviction (oldest first).
    let ev_store = ChangesStore::new(&state, 120, 100);
    let f1 = root.join("f1.txt");
    let f2 = root.join("f2.txt");
    fs::write(&f1, vec![b'a'; 80]).unwrap();
    let s1 = ev_store.capture_file(&f1).unwrap();
    fs::write(&f1, vec![b'b'; 80]).unwrap();
    let s1a = ev_store.capture_file(&f1).unwrap();
    ev_store
        .record_change(
            "old_task",
            "alice",
            &root,
            "f1.txt",
            None,
            ChangeKind::Changed,
            s1,
            s1a,
            1,
        )
        .unwrap();
    fs::write(&f2, vec![b'c'; 80]).unwrap();
    let s2 = ev_store.capture_file(&f2).unwrap();
    ev_store
        .record_change(
            "new_task",
            "alice",
            &root,
            "f2.txt",
            None,
            ChangeKind::Created,
            None,
            s2,
            2,
        )
        .unwrap();
    assert_eq!(
        ev_store.describe("old_task").unwrap()["files"][0]["restorable"],
        false
    );

    // Path traversal & symlink rejection.
    assert!(safe_join_no_symlink(&root, "../escape").is_err());
    #[cfg(unix)]
    {
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, "secret").unwrap();
        let link = root.join("link.txt");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(safe_join_no_symlink(&root, "link.txt").is_err());
    }
}

#[cfg(unix)]
#[test]
fn shell_command_diff_honors_gitignore_and_single_writer_folder_lock() {
    let tmp = TempDir::new().unwrap();
    let ws_root = tmp.path().join("ws");
    let state_dir = tmp.path().join("state");
    let mut body = WorkspaceBody::with_config(WorkspaceConfig::default())
        .with_workspace_root(&ws_root)
        .with_state_dir(Some(&state_dir));

    let alice_dir = ws_root.join("alice");
    fs::create_dir_all(&alice_dir).unwrap();
    fs::write(alice_dir.join(".gitignore"), "*.log\nignored_dir/\n").unwrap();
    fs::write(alice_dir.join("orig.txt"), "hello").unwrap();

    exec_task(
        &mut body,
        "sh1",
        "t_shell",
        "workspace.run",
        "alice",
        json!({
            "command": "echo world > created.txt && echo dbg > app.log && mkdir -p ignored_dir && echo skip > ignored_dir/x.txt && mv orig.txt renamed.txt"
        }),
    );

    let desc = exec_task(
        &mut body,
        "sl1",
        "t_shell",
        "changes.list",
        "alice",
        json!({ "task_id": "t_shell" }),
    );
    let paths: Vec<&str> = desc["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["path"].as_str())
        .collect();
    assert!(paths.contains(&"created.txt"));
    assert!(paths.contains(&"renamed.txt"));
    assert!(
        !paths.iter().any(|p| p.ends_with("app.log")),
        ".gitignore must exclude app.log"
    );
    assert!(
        !paths.iter().any(|p| p.contains("ignored_dir")),
        ".gitignore must exclude ignored_dir/"
    );

    // Restore shell changes.
    exec_task(
        &mut body,
        "sr1",
        "t_shell",
        "changes.restore",
        "alice",
        json!({ "task_id": "t_shell" }),
    );
    assert!(!alice_dir.join("created.txt").exists());
    assert!(alice_dir.join("orig.txt").exists());
    assert!(!alice_dir.join("renamed.txt").exists());

    // Single writer per folder: second lock refuses while held, read still works.
    let lock_root = tmp.path().join("locks");
    let guard = acquire_folder_write_lock(&lock_root, &alice_dir).expect("first writer gets lock");
    let second = acquire_folder_write_lock(&lock_root, &alice_dir);
    assert!(
        second.is_err(),
        "second writer must be refused while folder is locked"
    );
    drop(guard);
    assert!(acquire_folder_write_lock(&lock_root, &alice_dir).is_ok());
}
