//! `[embed]` TOML section parser.

use toml_edit::Table;

use super::*;

pub(super) fn parse_embed_section(
    root: &Table,
    cfg: &mut GatewayConfig,
) -> Result<(), ConfigError> {
    if let Some(embed_tbl) = get_opt_table(root, "embed")? {
        if let Some(backend) = get_opt_str(embed_tbl, "backend", "embed.backend")? {
            cfg.embed.backend = EmbedBackendKind::parse(&backend).ok_or_else(|| {
                ConfigError::InvalidValue {
                    key: "embed.backend".to_owned(),
                    value: backend,
                    expected: "'none', 'hash', 'embeddinggemma2_http', 'embeddinggemma2_stdio', 'embeddinggemma2_remote', or 'openai_compatible'",
                }
            })?;
        }
        if let Some(mv) = get_opt_str(embed_tbl, "model_ver", "embed.model_ver")? {
            if mv.trim().is_empty() {
                return Err(ConfigError::InvalidValue {
                    key: "embed.model_ver".to_owned(),
                    value: mv,
                    expected: "non-empty model version",
                });
            }
            cfg.embed.model_ver = mv;
        }
        if let Some(dim) = get_opt_i64(embed_tbl, "dim_d", "embed.dim_d")? {
            let v = check_u64_range("embed.dim_d", dim, 1, 8192, "1..=8192")?;
            cfg.embed.dim_d = v as u32;
        }
        if let Some(timeout_ms) = get_opt_i64(embed_tbl, "timeout_ms", "embed.timeout_ms")? {
            cfg.embed.timeout_ms =
                check_u64_range("embed.timeout_ms", timeout_ms, 1, 600_000, "1..=600000")?;
        }
        if let Some(mp) = get_opt_str(embed_tbl, "model_path", "embed.model_path")?
            && !mp.trim().is_empty()
        {
            cfg.embed.model_path = Some(PathBuf::from(mp));
        }
        if let Some(ep) = get_opt_str(embed_tbl, "endpoint_url", "embed.endpoint_url")?
            && !ep.trim().is_empty()
        {
            cfg.embed.endpoint_url = Some(ep);
        }
        if let Some(prog) = get_opt_str(embed_tbl, "program", "embed.program")?
            && !prog.trim().is_empty()
        {
            cfg.embed.program = Some(prog);
        }
        if embed_tbl.get("args").is_some() {
            cfg.embed.args = get_opt_str_array(embed_tbl, "args", "embed.args")?;
        }
        if let Some(rm) = get_opt_str(embed_tbl, "remote_model", "embed.remote_model")?
            && !rm.trim().is_empty()
        {
            cfg.embed.remote_model = Some(rm);
        }
    }

    Ok(())
}
