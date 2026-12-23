use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use monoharness_gateway::{
    Clock, CueRecorder, DiagnosticSink, DoorController, EmbedBackendKind, GatewayConfig,
    GatewayHandle, GatewayOptions, GatewayOwner, GatewayRuntime, GatewaySeams, LoadedGatewayEnv,
    OwnerMode, OwnerParams, PluginConfig, PluginEnvContext, PluginSupervisor, ResolvedPaths,
    RestartPolicy, RunLog, SystemClock, ValveDoorController, load_approval_secrets,
    load_or_init_gateway_env, resolve_approval_mac_key, resolve_paths,
};
use monoharness_protocol::ActorId;
use monoharness_reason::{LocalEmbedSidecar, ModelProvider};
use monoharness_store::{SegmentedStore, StoreConfig};
use monoharness_valve::Valve;
use serde::Serialize;

pub(crate) use monoharness_gateway::governance::{
    build_valve_config, build_valve_snapshot, owner_actor_from_cfg,
};

pub(crate) fn load_paths(
    config_path: Option<&Path>,
) -> Result<(Option<GatewayConfig>, ResolvedPaths), String> {
    let paths = resolve_paths(config_path).map_err(|e| e.to_string())?;
    let cfg = if paths.config_path.exists() {
        Some(
            monoharness_gateway::load_config_file(&paths.config_path, &paths.secrets_path)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let effective_paths = if let Some(ref c) = cfg
        && let Some(ref data_dir) = c.data_dir
    {
        ResolvedPaths {
            config_path: paths.config_path,
            secrets_path: paths.secrets_path,
            data_dir: data_dir.clone(),
        }
    } else {
        paths
    };
    Ok((cfg, effective_paths))
}

pub(crate) fn open_store_readonly(data_dir: &Path) -> Result<SegmentedStore, String> {
    if !data_dir.exists() {
        return Err(format!(
            "store directory '{}' does not exist",
            data_dir.display()
        ));
    }
    SegmentedStore::open(StoreConfig::new(data_dir.to_path_buf()))
        .map_err(|e| format!("failed to open store '{}': {e}", data_dir.display()))
}

pub(crate) fn print_startup_not_ready(
    loaded: &LoadedGatewayEnv,
    startup_err: &dyn std::fmt::Display,
    err: &mut dyn Write,
) {
    let _ = writeln!(err, "{startup_err}");
    let _ = writeln!(
        err,
        "config path: {}\nsecrets path: {}\nset a provider key in secrets.toml under [providers.<id>] api_key (or the provider's own env variable); choose the provider with /provider in the TUI",
        loaded.paths.config_path.display(),
        loaded.paths.secrets_path.display(),
    );
}

pub(crate) fn write_json_pretty<T: Serialize + ?Sized>(
    out: &mut dyn Write,
    value: &T,
) -> Result<(), String> {
    writeln!(
        out,
        "{}",
        serde_json::to_string_pretty(value).map_err(|e| e.to_string())?
    )
    .map_err(|e| e.to_string())
}

fn find_workspace_root_for_cli() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if manifest
        .join("lab/adapters/eval_helpers/embeddinggemma2_sidecar.py")
        .is_file()
    {
        return manifest;
    }
    if let Ok(cwd) = std::env::current_dir()
        && cwd
            .join("lab/adapters/eval_helpers/embeddinggemma2_sidecar.py")
            .is_file()
    {
        return cwd;
    }
    manifest
}

pub(crate) fn maybe_start_embed_sidecar(
    cfg: &mut GatewayConfig,
    json_mode: bool,
    err: &mut dyn Write,
) -> Result<Option<LocalEmbedSidecar>, String> {
    if cfg.embed.backend != EmbedBackendKind::EmbeddingGemma2Http {
        return Ok(None);
    }
    if cfg
        .embed
        .endpoint_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || std::env::var("MONOHARNESS_EMBED_ENDPOINT").is_ok_and(|s| !s.trim().is_empty())
    {
        return Ok(None);
    }

    let ws_root = find_workspace_root_for_cli();
    let script = ws_root.join("lab/adapters/eval_helpers/embeddinggemma2_sidecar.py");
    let model_dir = cfg
        .embed
        .model_path
        .clone()
        .unwrap_or_else(|| ws_root.join("lab/datasets/embedder_models/embeddinggemma-2"));
    if !script.is_file() {
        return Err(format!(
            "embeddinggemma2_http sidecar script not found at '{}'",
            script.display()
        ));
    }
    if !model_dir.is_dir() {
        return Err(format!(
            "embeddinggemma2_http requires embed.model_path pointing to an existing directory (missing '{}')",
            model_dir.display()
        ));
    }
    cfg.embed.model_path = Some(model_dir.clone());

    if !json_mode {
        let _ = writeln!(
            err,
            "[embedder] memuat EmbeddingGemma 2 dari {} ...",
            model_dir.display()
        );
        let _ = err.flush();
    }

    let sidecar = LocalEmbedSidecar::start(&script, &model_dir, &ws_root)?;
    let url = sidecar.url().to_owned();
    let device_info = sidecar.device_info().to_owned();
    cfg.embed.endpoint_url = Some(url.clone());
    if !json_mode {
        let _ = writeln!(
            err,
            "[embedder] EmbeddingGemma 2 siap ({device_info}) di {url}"
        );
        let _ = err.flush();
    }
    Ok(Some(sidecar))
}

pub(crate) fn load_ready_gateway_env(
    config_path: Option<&Path>,
    has_provider_override: bool,
    err: &mut dyn Write,
) -> Result<Option<LoadedGatewayEnv>, String> {
    let loaded = load_or_init_gateway_env(config_path, |k| std::env::var(k).ok())
        .map_err(|e| e.to_string())?;
    if !has_provider_override && let Err(startup_err) = loaded.ensure_startup_ready() {
        print_startup_not_ready(&loaded, &startup_err, err);
        return Ok(None);
    }
    Ok(Some(loaded))
}

pub(crate) struct BootGatewayParams {
    pub data_dir: Option<PathBuf>,
    pub known_actors: Vec<ActorId>,
    pub provider_override: Option<Arc<dyn ModelProvider>>,
    pub json_mode: bool,
}

pub(crate) struct BootedGateway {
    pub runtime: GatewayRuntime,
    pub owner_actor: ActorId,
    pub store_dir: PathBuf,
    pub cfg: GatewayConfig,
    pub clock: Arc<SystemClock>,
    pub _embed_sidecar: Option<LocalEmbedSidecar>,
}

/// Boots Valve (via `spawn_blocking` so `cedar-policy-symcc` can drive its internal runtime),
/// optional local embedder sidecar, and [`GatewayRuntime`] with shared defaults.
pub(crate) async fn boot_gateway_runtime<D, F>(
    loaded: &LoadedGatewayEnv,
    params: BootGatewayParams,
    wrap_doors: F,
    err: &mut dyn Write,
) -> Result<BootedGateway, String>
where
    D: DoorController + 'static,
    F: FnOnce(ValveDoorController) -> D,
{
    let owner_actor = owner_actor_from_cfg(Some(loaded.config.policy_sections()));
    let valve_cfg = build_valve_config(loaded.config.policy_sections());
    let mut snapshot = build_valve_snapshot(
        loaded.config.policy_sections(),
        &owner_actor,
        SystemClock::new().now(),
    );
    let tz = loaded.config.soul.timezone.trim();
    for actor in params.known_actors {
        if !tz.is_empty() {
            snapshot
                .recipient_timezones
                .entry(actor.clone())
                .or_insert_with(|| tz.to_owned());
        }
        snapshot.known_actors.insert(actor);
    }

    let approval_secrets =
        load_approval_secrets(Some(&loaded.paths.secrets_path), |k| std::env::var(k).ok())
            .map_err(|e| e.to_string())?;
    let mac_key = resolve_approval_mac_key(&approval_secrets);

    // Build Valve (runs cedar-policy-symcc cvc5 verification) outside the async runtime context.
    let mut valve =
        tokio::task::spawn_blocking(move || Valve::with_default_policies(valve_cfg, snapshot))
            .await
            .map_err(|e| format!("valve policy verification task failed: {e}"))?
            .map_err(|e| format!("valve policy verification failed: {e}"))?;
    valve.set_approval_attestation_key(mac_key);
    let door_controller = wrap_doors(ValveDoorController::new(valve));

    let mut cfg = loaded.config.clone();
    let store_dir = params
        .data_dir
        .unwrap_or_else(|| loaded.paths.data_dir.clone());
    cfg.data_dir = Some(store_dir.clone());
    let embed_sidecar = if params.provider_override.is_none() {
        maybe_start_embed_sidecar(&mut cfg, params.json_mode, err)?
    } else {
        None
    };

    let clock = Arc::new(SystemClock::new());
    let diagnostics = DiagnosticSink::new(&loaded.secrets);
    let attachments = monoharness_gateway::open_attachment_seam(
        &store_dir,
        Some(&loaded.paths.secrets_path),
        clock.clone(),
    )
    .map_err(|e| format!("attachment store startup failed: {e}"))?;

    let runtime = GatewayRuntime::start_segmented_with_configured_core(
        cfg.clone(),
        &loaded.secrets,
        store_dir.clone(),
        door_controller,
        GatewayOptions {
            clock: clock.clone(),
            provider: params.provider_override,
            diagnostics,
            cues: CueRecorder::new(),
            seams: GatewaySeams {
                attachments: Some(attachments),
                ..GatewaySeams::default()
            },
            plugin_secrets_path: Some(loaded.paths.secrets_path.clone()),
            plugin_config_dir: loaded
                .paths
                .config_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .or_else(|| Some(PathBuf::from("."))),
        },
    )
    .await
    .map_err(|e| format!("gateway startup failed: {e}"))?;

    Ok(BootedGateway {
        runtime,
        owner_actor,
        store_dir,
        cfg,
        clock,
        _embed_sidecar: embed_sidecar,
    })
}

/// Returns `true` when `id` matches a built-in extension compiled into this binary.
pub(crate) fn is_builtin_extension(id: &str) -> bool {
    let trimmed = id.trim();
    builtin_extensions().iter().any(|b| b.id == trimmed)
}

/// Built-in extensions compiled into this binary and started over Waist-2 like any plugin.
pub(crate) fn builtin_extensions() -> Vec<monoharness_gateway::BuiltinExtension> {
    let Ok(exe) = std::env::current_exe() else {
        return Vec::new();
    };
    vec![monoharness_gateway::BuiltinExtension {
        id: "workspace".to_owned(),
        display_name: "Workspace".to_owned(),
        kind: monoharness_gateway::PluginKind::Capability,
        manifest_toml: monoharness_workspace::MANIFEST_TOML,
        metadata_json: monoharness_workspace::METADATA_JSON,
        ui_files: monoharness_workspace::BUILTIN_UI_FILES,
        skills: monoharness_workspace::BUILTIN_SKILLS,
        command: exe,
        args: vec!["__builtin-workspace".to_owned()],
    }]
}

/// Starts the run log, the plugin supervisor for `plugins` and the gateway owner over a
/// booted runtime.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start_owner(
    handle: &GatewayHandle,
    loaded: &LoadedGatewayEnv,
    env_ctx: PluginEnvContext,
    clock: Arc<dyn Clock>,
    plugins: Vec<PluginConfig>,
    store_dir: &Path,
    cfg: GatewayConfig,
    owner_actor: ActorId,
) -> (PluginSupervisor, Arc<GatewayOwner>) {
    let runlog = RunLog::new(
        Arc::clone(&clock),
        handle.diagnostics().clone(),
        Some(RunLog::default_file(store_dir)),
    );
    runlog.attach_diagnostics(handle.diagnostics());
    let supervisor = PluginSupervisor::new(
        handle.clone(),
        env_ctx,
        clock,
        runlog.clone(),
        RestartPolicy::default(),
        plugins,
    );
    supervisor.set_builtins(builtin_extensions());
    let owner = Arc::new(GatewayOwner::new(OwnerParams {
        handle: handle.clone(),
        supervisor: supervisor.clone(),
        runlog,
        mode: OwnerMode::Serve,
        config: cfg,
        config_path: loaded.paths.config_path.clone(),
        secrets_path: loaded.paths.secrets_path.clone(),
        data_dir: store_dir.to_path_buf(),
        owner_actor,
    }));
    (supervisor, owner)
}

/// Waits for Ctrl-C, SIGTERM, the optional `exit_after_ms` timer or the optional shutdown hook.
pub(crate) async fn wait_for_shutdown(
    exit_after_ms: Option<u64>,
    shutdown_rx: Option<tokio::sync::oneshot::Receiver<()>>,
) {
    let ctrl_c = tokio::signal::ctrl_c();

    #[cfg(unix)]
    let sigterm = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                let _ = sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let sigterm = std::future::pending::<()>();

    let timer = async move {
        match exit_after_ms {
            Some(ms) => tokio::time::sleep(std::time::Duration::from_millis(ms)).await,
            None => std::future::pending::<()>().await,
        }
    };

    let hook = async move {
        match shutdown_rx {
            Some(rx) => {
                let _ = rx.await;
            }
            None => std::future::pending::<()>().await,
        }
    };

    tokio::select! {
        _ = ctrl_c => {}
        _ = sigterm => {}
        _ = timer => {}
        _ = hook => {}
    }
}
