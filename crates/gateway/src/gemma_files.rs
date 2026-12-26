//! Fetches the files of the local `EmbeddingGemma 2` once: the text model, its tokenizer and
//! ONNX Runtime, 220 MB together. Each file is a fixed version with a known checksum.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use monoharness_reason::{GEMMA_MODEL, GEMMA_TOKENIZER, GEMMA_WEIGHTS, LocalGemma, ONNX_LIBRARY};
use sha2::{Digest, Sha256};

use crate::runlog::RunLog;

const MODEL_URL: &str = "https://huggingface.co/onnx-community/embeddinggemma-2-ONNX/resolve/daa72c51243991dfcaf9f9137d2c573d8f7790c0";
const RUNTIME_URL: &str =
    "https://github.com/microsoft/onnxruntime/releases/download/v1.31.1/onnxruntime-";
const RUNTIME_VERSION: &str = "1.31.1";

/// Name in the folder, path at [`MODEL_URL`], SHA-256.
const MODEL_FILES: [(&str, &str, &str); 3] = [
    (
        GEMMA_TOKENIZER,
        "tokenizer.json",
        "4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4",
    ),
    (
        GEMMA_MODEL,
        "onnx/model_q4.onnx",
        "f9eeba97acddf139b8ee2ddf04bc30dceafa88de93fadf74d7644e0d61a477a9",
    ),
    (
        GEMMA_WEIGHTS,
        "onnx/model_q4.onnx_data",
        "c3975f2d1ab7a1878ae31a7d7a9b7804a827aff3800b60dfceafce21cac3df49",
    ),
];

/// The build of ONNX Runtime for this computer: name of its archive, ending, SHA-256.
const RUNTIME: Option<(&str, &str, &str)> =
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some((
            "linux-x64",
            "tgz",
            "c849e36a1ef3e22d4ff217b9d1ce4a3cf5b9467b975610913ae959ad5b16bdc9",
        ))
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some((
            "linux-aarch64",
            "tgz",
            "5317505e2da99be65f8e2775ba3c2afd6d2961fd78aba1bd8f56159f48820c78",
        ))
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some((
            "osx-arm64",
            "tgz",
            "2e1344a1926ee50eb25b38153cb6992c3567515aef0e677a1a520a1798896d6f",
        ))
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some((
            "win-x64",
            "zip",
            "5869e26bb25314375f2d5ef1877e3ea06b1543d6c710e6e4a1ec2f7177ab4b2c",
        ))
    } else {
        None
    };

/// So long the start of the program has the line and the disk to itself.
const HEAD_START: Duration = Duration::from_secs(20);
const TRY_AGAIN: Duration = Duration::from_mins(30);

/// Where the files are unless the owner names a folder: one place for all installations of a user.
#[must_use]
pub fn default_gemma_dir() -> PathBuf {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let cache = set("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .or_else(|| set("LOCALAPPDATA").map(PathBuf::from))
        .unwrap_or_else(std::env::temp_dir);
    cache.join("monoharness").join("embeddinggemma-2")
}

fn is_complete(folder: &Path) -> bool {
    (MODEL_FILES.iter().map(|(name, _, _)| *name))
        .chain([ONNX_LIBRARY])
        .all(|name| folder.join(name).is_file())
}

/// Streams `url` into `to`, which appears only when it is whole and has the right checksum.
async fn fetch(client: &reqwest::Client, url: &str, sha256: &str, to: &Path) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;

    let failed = |e: &dyn std::fmt::Display| format!("{url}: {e}");
    let part = to.with_extension(format!("part{}", std::process::id()));
    let mut answer = (client.get(url).send().await)
        .and_then(reqwest::Response::error_for_status)
        .map_err(|e| failed(&e))?;
    let mut file = tokio::fs::File::create(&part)
        .await
        .map_err(|e| failed(&e))?;
    let mut sum = Sha256::new();
    while let Some(piece) = answer.chunk().await.map_err(|e| failed(&e))? {
        sum.update(&piece);
        file.write_all(&piece).await.map_err(|e| failed(&e))?;
    }
    file.flush().await.map_err(|e| failed(&e))?;
    drop(file);
    let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if sum != sha256 {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(failed(&"the file is not the expected one"));
    }
    (tokio::fs::rename(&part, to).await).map_err(|e| failed(&e))
}

async fn fetch_all(folder: &Path) -> Result<(), String> {
    let Some((system, ending, sha256)) = RUNTIME else {
        return Err("there is no ONNX Runtime for this kind of computer".to_owned());
    };
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", folder.display());
    (tokio::fs::create_dir_all(folder).await).map_err(|e| failed(&e))?;
    let client = reqwest::Client::builder()
        .user_agent("monoharness")
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_mins(1))
        .build()
        .map_err(|e| failed(&e))?;
    for (name, path, sha256) in MODEL_FILES {
        let to = folder.join(name);
        if !to.is_file() {
            fetch(&client, &format!("{MODEL_URL}/{path}"), sha256, &to).await?;
        }
    }
    let library = folder.join(ONNX_LIBRARY);
    if !library.is_file() {
        let archive = folder.join(format!("runtime.{ending}"));
        let url = format!("{RUNTIME_URL}{system}-{RUNTIME_VERSION}.{ending}");
        fetch(&client, &url, sha256, &archive).await?;
        let unpacked = folder.join("runtime");
        let take = move || -> Result<(), String> {
            crate::marketplace::extract_archive(&archive, &unpacked)?;
            let inside = unpacked
                .join(format!("onnxruntime-{system}-{RUNTIME_VERSION}"))
                .join("lib")
                .join(ONNX_LIBRARY);
            let part = library.with_extension("part");
            (std::fs::copy(&inside, &part).and_then(|_| std::fs::rename(&part, &library)))
                .map_err(|e| format!("{}: {e}", inside.display()))?;
            let _ = std::fs::remove_dir_all(&unpacked);
            let _ = std::fs::remove_file(&archive);
            Ok(())
        };
        (tokio::task::spawn_blocking(take).await).map_err(|e| e.to_string())??;
    }
    Ok(())
}

/// The model, loaded from `folder` or from its usual place, for a process that does nothing else.
/// Its files are fetched first when they are not there.
pub async fn ready_gemma(folder: Option<PathBuf>) -> Result<Arc<LocalGemma>, String> {
    let gemma = Arc::new(LocalGemma::new(folder.unwrap_or_else(default_gemma_dir)));
    if !is_complete(gemma.folder()) {
        fetch_all(gemma.folder()).await?;
    }
    let loading = Arc::clone(&gemma);
    (tokio::task::spawn_blocking(move || loading.load()).await)
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    Ok(gemma)
}

/// Gets the model ready while the program already works: loads it, and fetches it first when it
/// is not there. `then` runs once there are vectors.
pub(crate) async fn prepare(
    gemma: Arc<LocalGemma>,
    log: RunLog,
    then: impl FnOnce() + Send + 'static,
) {
    while !is_complete(gemma.folder()) {
        tokio::time::sleep(HEAD_START).await;
        log.info("embedder", "fetching EmbeddingGemma 2 (220 MB, once)");
        if let Err(e) = fetch_all(gemma.folder()).await {
            log.warn(
                "embedder",
                &format!("EmbeddingGemma 2 is not here yet, search goes by words: {e}"),
            );
            if RUNTIME.is_none() {
                return;
            }
            tokio::time::sleep(TRY_AGAIN).await;
        }
    }
    let loaded = tokio::task::spawn_blocking(move || {
        gemma.load().map(|()| then()).map_err(|e| e.to_string())
    });
    match loaded.await.unwrap_or_else(|e| Err(e.to_string())) {
        Ok(()) => log.info("embedder", "EmbeddingGemma 2 is ready"),
        Err(e) => log.warn("embedder", &format!("EmbeddingGemma 2 does not load: {e}")),
    }
}
