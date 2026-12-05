//! Standalone `plugin-pdf-reader` Waist-2 NDJSON `stdio` capability plugin binary
//! with bidirectional `blob/get` resolution for Gateway-staged PDF attachments.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use monoagens_body_kit::PersistentBodyRuntime;
use monoagens_body_sdk::{
    BlobGetResult, InboundFrame, OutboundBuilder, RpcId, Waist2Response, parse_inbound_line,
    verify_blob_get,
};
use plugin_pdf_reader::{PdfBlobResolver, PdfReaderBody};
use serde_json::Value;

type PendingMap = Arc<Mutex<HashMap<String, mpsc::SyncSender<Waist2Response<Value>>>>>;

struct StdioBlobBridge {
    stdout: Arc<Mutex<io::Stdout>>,
    builder: Mutex<OutboundBuilder>,
    pending: PendingMap,
}

impl StdioBlobBridge {
    fn new(stdout: Arc<Mutex<io::Stdout>>, pending: PendingMap) -> Self {
        Self {
            stdout,
            builder: Mutex::new(OutboundBuilder::new("pdf-reader")),
            pending,
        }
    }
}

fn rpc_id_key(id: &RpcId) -> String {
    match id {
        RpcId::Int(n) => format!("i:{n}"),
        RpcId::Str(s) => format!("s:{s}"),
    }
}

impl PdfBlobResolver for StdioBlobBridge {
    fn fetch_blob(&self, blob_ref: &str) -> Result<Vec<u8>, String> {
        let req = {
            let mut b = self
                .builder
                .lock()
                .map_err(|_| "outbound builder lock poisoned".to_owned())?;
            b.blob_get(blob_ref.to_owned(), None)
        };
        let id = req
            .id
            .as_ref()
            .ok_or_else(|| "outbound blob/get missing request id".to_owned())?;
        let key = rpc_id_key(id);
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut map = self
                .pending
                .lock()
                .map_err(|_| "pending RPC map lock poisoned".to_owned())?;
            map.insert(key.clone(), tx);
        }

        let wire =
            serde_json::to_string(&req).map_err(|e| format!("failed to encode blob/get: {e}"))?;
        {
            let mut out = self
                .stdout
                .lock()
                .map_err(|_| "stdout lock poisoned".to_owned())?;
            if let Err(err) = writeln!(out, "{wire}").and_then(|()| out.flush()) {
                if let Ok(mut map) = self.pending.lock() {
                    map.remove(&key);
                }
                return Err(format!("failed to write blob/get to stdout: {err}"));
            }
        }

        let resp = rx
            .recv()
            .map_err(|_| "Gateway closed before replying to blob/get".to_owned())?;
        if let Some(err) = resp.error {
            return Err(format!("Gateway blob/get error [{}]: {}", err.code, err.message));
        }
        let val = resp
            .result
            .ok_or_else(|| "Gateway blob/get response missing result".to_owned())?;
        let res: BlobGetResult =
            serde_json::from_value(val).map_err(|e| format!("invalid blob/get result: {e}"))?;
        verify_blob_get(&res, None)
            .map_err(|e| format!("blob/get SHA-256 verification failed [{}]: {}", e.code, e.message))?;
        res.bytes
            .map(|p| p.0)
            .ok_or_else(|| "blob/get returned no inline bytes".to_owned())
    }
}

fn main() {
    let (body, state_dir) = match PdfReaderBody::from_env() {
        Ok(res) => res,
        Err(err) => {
            eprintln!("plugin-pdf-reader configuration error: {err}");
            std::process::exit(1);
        }
    };

    let stdout = Arc::new(Mutex::new(io::stdout()));
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
    let bridge = Arc::new(StdioBlobBridge::new(
        Arc::clone(&stdout),
        Arc::clone(&pending),
    ));
    let mut body = body.with_blob_resolver(bridge);
    let mut runtime = PersistentBodyRuntime::new(state_dir);

    let (req_tx, req_rx) = mpsc::channel::<String>();
    let pending_reader = Arc::clone(&pending);
    let reader_handle = thread::spawn(move || {
        let stdin = io::stdin();
        let mut reader = stdin.lock();
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match parse_inbound_line(trimmed) {
                        Ok(InboundFrame::Response(resp)) => {
                            if let Some(id) = resp.id.as_ref() {
                                let key = rpc_id_key(id);
                                if let Ok(mut map) = pending_reader.lock()
                                    && let Some(tx) = map.remove(&key)
                                {
                                    let _ = tx.send(resp);
                                }
                            }
                        }
                        _ => {
                            if req_tx.send(trimmed.to_owned()).is_err() {
                                break;
                            }
                        }
                    }
                }
                Err(_) => break,
            }
        }
    });

    while let Ok(line) = req_rx.recv() {
        if let Some(reply) = runtime.dispatch_line(&line, &mut body) {
            let Ok(mut out) = stdout.lock() else {
                break;
            };
            if writeln!(out, "{reply}").and_then(|()| out.flush()).is_err() {
                break;
            }
        }
    }

    let _ = reader_handle.join();
}
