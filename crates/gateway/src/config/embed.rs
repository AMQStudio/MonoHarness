//! `[embed]` section.

use super::*;

#[derive(Deserialize)]
#[serde(expecting = "a table")]
pub(super) struct RawEmbed {
    backend: Option<String>,
    model_ver: Option<String>,
    dim_d: Option<i64>,
    timeout_ms: Option<i64>,
    model_path: Option<String>,
    endpoint_url: Option<String>,
    program: Option<String>,
    args: Option<Vec<String>>,
    remote_model: Option<String>,
}

pub(super) fn validate_embed(raw: RawEmbed, embed: &mut EmbedConfig) -> Result<(), ConfigError> {
    if let Some(backend) = raw.backend {
        embed.backend =
            EmbedBackendKind::parse(&backend).ok_or_else(|| ConfigError::InvalidValue {
                key: "embed.backend".to_owned(),
                value: backend,
                expected: "'embeddinggemma2', 'hash', 'embeddinggemma2_http', 'embeddinggemma2_stdio', 'embeddinggemma2_remote', or 'openai_compatible'",
            })?;
    }
    if let Some(mv) = raw.model_ver {
        if mv.trim().is_empty() {
            return Err(ConfigError::InvalidValue {
                key: "embed.model_ver".to_owned(),
                value: mv,
                expected: "non-empty model version",
            });
        }
        embed.model_ver = mv;
    }
    if let Some(dim) = raw.dim_d {
        embed.dim_d = check_u64_range("embed.dim_d", dim, 1, 8192, "1..=8192")? as u32;
    }
    if let Some(timeout_ms) = raw.timeout_ms {
        embed.timeout_ms =
            check_u64_range("embed.timeout_ms", timeout_ms, 1, 600_000, "1..=600000")?;
    }
    let non_empty = |s: Option<String>| s.filter(|s| !s.trim().is_empty());
    if let Some(mp) = non_empty(raw.model_path) {
        embed.model_path = Some(PathBuf::from(mp));
    }
    if let Some(ep) = non_empty(raw.endpoint_url) {
        embed.endpoint_url = Some(ep);
    }
    if let Some(prog) = non_empty(raw.program) {
        embed.program = Some(prog);
    }
    if let Some(args) = raw.args {
        embed.args = args;
    }
    if let Some(rm) = non_empty(raw.remote_model) {
        embed.remote_model = Some(rm);
    }
    Ok(())
}
