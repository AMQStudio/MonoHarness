//! Real-binary E2E tests for the built-in workspace extension (`__builtin-workspace`).

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = u32::from(chunk.get(2).copied().unwrap_or(0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn minimal_pdf(text: &str) -> Vec<u8> {
    let content = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
    let obj1 = b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_vec();
    let obj2 = b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n".to_vec();
    let obj3 = b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n".to_vec();
    let obj4 = format!(
        "4 0 obj\n<< /Length {} >>\nstream\n{content}\nendstream\nendobj\n",
        content.len()
    )
    .into_bytes();
    let obj5 =
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n".to_vec();

    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![0usize];
    for obj in [obj1, obj2, obj3, obj4, obj5] {
        offsets.push(out.len());
        out.extend_from_slice(&obj);
    }
    let xref_pos = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for off in &offsets[1..] {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

fn rpc_execute(id: i64, action_id: &str, cap: &str, actor: &str, payload: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "action/execute",
        "params": {
            "headers": { "protocol_version": { "major": 1, "minor": 0 }, "idempotency_key": format!("k-{action_id}") },
            "action_id": action_id,
            "capability_id": cap,
            "places": ["cap:workspace"],
            "audience": [actor],
            "payload": serde_json::to_vec(&payload).unwrap()
        }
    })
}

fn read_line_json(reader: &mut BufReader<impl std::io::Read>) -> Value {
    let mut line = String::new();
    let n = reader.read_line(&mut line).expect("read reply line");
    assert!(n > 0, "unexpected EOF waiting for reply");
    serde_json::from_str(line.trim()).expect("valid JSON-RPC reply")
}

#[test]
fn builtin_workspace_stdio_roundtrip_pdf_isolation_and_concurrency() {
    let tmp = TempDir::new().unwrap();
    let cfg_path = tmp.path().join("cfg").join("workspace.toml");
    let state_dir = tmp.path().join("state");
    let bin = env!("CARGO_BIN_EXE_monoharness");

    let mut child = Command::new(bin)
        .arg("__builtin-workspace")
        .env("MONOHARNESS_PLUGIN_CONFIG", &cfg_path)
        .env("MONOHARNESS_PLUGIN_STATE_DIR", &state_dir)
        .env("OPENAI_API_KEY", "sk-secret-must-not-leak")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn __builtin-workspace");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    // 1. Discover advertises concurrent=true and workspace/artifact/pdf capabilities
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "body/discover",
            "params": { "headers": { "protocol_version": { "major": 1, "minor": 0 }, "idempotency_key": "k-disc" } }
        })
    )
    .unwrap();
    let disc = read_line_json(&mut stdout);
    assert_eq!(disc["result"]["_meta"]["concurrent"], true);
    let caps: Vec<&str> = disc["result"]["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["id"].as_str())
        .collect();
    for expected in [
        "workspace.write",
        "workspace.read",
        "artifact.write",
        "pdf.index",
        "pdf.search",
    ] {
        assert!(caps.contains(&expected), "missing capability {expected}");
    }

    // 2. Write & read file for alice; bob cannot see alice's file
    writeln!(
        stdin,
        "{}",
        rpc_execute(
            2,
            "w1",
            "workspace.write",
            "per_alice",
            json!({ "path": "hello.txt", "text": "alice-only" })
        )
    )
    .unwrap();
    let w_resp = read_line_json(&mut stdout);
    assert_eq!(w_resp["result"]["receipt"]["outcome"], "done");

    writeln!(
        stdin,
        "{}",
        rpc_execute(
            3,
            "r1",
            "workspace.read",
            "per_alice",
            json!({ "path": "hello.txt" })
        )
    )
    .unwrap();
    let r_resp = read_line_json(&mut stdout);
    let r_detail: Value =
        serde_json::from_str(r_resp["result"]["receipt"]["detail"].as_str().unwrap()).unwrap();
    assert!(r_detail["text"].as_str().unwrap().contains("alice-only"));

    writeln!(
        stdin,
        "{}",
        rpc_execute(
            4,
            "r2",
            "workspace.read",
            "per_bob",
            json!({ "path": "hello.txt" })
        )
    )
    .unwrap();
    let bob_resp = read_line_json(&mut stdout);
    assert_eq!(bob_resp["result"]["receipt"]["outcome"], "failed");

    // 3. Artifact write & get
    writeln!(
        stdin,
        "{}",
        rpc_execute(
            5,
            "a1",
            "artifact.write",
            "per_alice",
            json!({ "title": "Note", "kind": "markdown", "content": "# Hello" })
        )
    )
    .unwrap();
    let a_resp = read_line_json(&mut stdout);
    assert_eq!(a_resp["result"]["receipt"]["outcome"], "done");
    let a_detail: Value =
        serde_json::from_str(a_resp["result"]["receipt"]["detail"].as_str().unwrap()).unwrap();
    let art_id = a_detail["id"].as_str().unwrap();

    writeln!(
        stdin,
        "{}",
        rpc_execute(
            6,
            "a2",
            "artifact.get",
            "per_alice",
            json!({ "id": art_id })
        )
    )
    .unwrap();
    let ag_resp = read_line_json(&mut stdout);
    assert_eq!(ag_resp["result"]["receipt"]["outcome"], "done");

    // 4. PDF index & search
    let pdf_b64 = base64_encode(&minimal_pdf("Quantum banana orchard"));
    writeln!(
        stdin,
        "{}",
        rpc_execute(
            7,
            "p1",
            "pdf.index",
            "per_alice",
            json!({ "doc_id": "doc1", "title": "Orchard", "bytes_base64": pdf_b64 })
        )
    )
    .unwrap();
    let pi_resp = read_line_json(&mut stdout);
    assert_eq!(pi_resp["result"]["receipt"]["outcome"], "done");

    writeln!(
        stdin,
        "{}",
        rpc_execute(
            8,
            "p2",
            "pdf.search",
            "per_alice",
            json!({ "query": "banana orchard" })
        )
    )
    .unwrap();
    let ps_resp = read_line_json(&mut stdout);
    let ps_detail: Value =
        serde_json::from_str(ps_resp["result"]["receipt"]["detail"].as_str().unwrap()).unwrap();
    assert!(ps_detail["total_hits"].as_u64().unwrap_or(0) >= 1);

    // 5. Concurrent request: slow shell command must not block fast workspace.read
    #[cfg(unix)]
    {
        writeln!(
            stdin,
            "{}",
            rpc_execute(
                9,
                "slow1",
                "workspace.run",
                "per_alice",
                json!({ "command": "sleep 1 && printf '%s' \"$OPENAI_API_KEY\"" })
            )
        )
        .unwrap();
        let t0 = Instant::now();
        writeln!(
            stdin,
            "{}",
            rpc_execute(
                10,
                "fast1",
                "workspace.read",
                "per_alice",
                json!({ "path": "hello.txt" })
            )
        )
        .unwrap();
        let first = read_line_json(&mut stdout);
        let second = read_line_json(&mut stdout);
        let elapsed = t0.elapsed();
        assert_eq!(
            first["id"], 10,
            "fast workspace.read must answer before slow workspace.run"
        );
        assert_eq!(second["id"], 9);
        assert!(
            elapsed >= Duration::from_millis(800),
            "slow command still ran"
        );
        let slow_detail: Value =
            serde_json::from_str(second["result"]["receipt"]["detail"].as_str().unwrap()).unwrap();
        assert_eq!(slow_detail["stdout"], "", "OPENAI_API_KEY must not leak");
    }

    drop(stdin);
    let status = child.wait().unwrap();
    assert!(status.success());
    assert!(cfg_path.exists(), "workspace.toml auto-initialized");
}

#[test]
fn cli_refuses_install_disable_remove_of_builtin_workspace() {
    let tmp = TempDir::new().unwrap();
    let cfg = tmp.path().join("monoharness.toml");
    let bin = env!("CARGO_BIN_EXE_monoharness");
    for args in [
        vec!["plugin", "install", "workspace"],
        vec!["plugin", "disable", "workspace"],
        vec!["plugin", "remove", "workspace"],
    ] {
        let out = Command::new(bin)
            .arg("--config")
            .arg(&cfg)
            .args(&args)
            .output()
            .unwrap();
        assert!(!out.status.success(), "expected refusal for {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("built into MonoHarness"),
            "unexpected stderr for {args:?}: {stderr}"
        );
    }
}
