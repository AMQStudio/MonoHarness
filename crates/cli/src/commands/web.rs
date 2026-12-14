//! `monoharness web`: boots the gateway owner (same runtime as `serve`) and
//! hosts the WebUI SPA via `monoharness-web` on loopback only.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use monoharness_gateway::{
    AdminServer, Clock, GatewayOwner, LockError, OwnerMode, OwnerParams, PluginEnvContext,
    PluginSupervisor, RestartPolicy, RunLog, acquire_data_dir_lock, load_or_init_gateway_env,
    load_plugin_env_secrets,
};
use monoharness_protocol::ActorId;
use monoharness_reason::{ModelProvider, ScriptedModelProvider};
use monoharness_web::{AppState, AuthState, WebConfig};

use crate::WebArgs;
use crate::common::{BootGatewayParams, BootedGateway, boot_gateway_runtime};

fn open_browser(url: &str) {
    // Skip in SSH/headless sessions: the printed URL is the fallback.
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return;
    }
    #[cfg(target_os = "windows")]
    let spawned = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(url).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open").arg(url).spawn();
    let _ = spawned;
}

async fn wait_for_web_shutdown() {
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
    tokio::select! {
        _ = ctrl_c => {}
        _ = sigterm => {}
    }
}

pub(crate) fn cmd_web(
    config_path: Option<&Path>,
    args: WebArgs,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<u8, String> {
    let loaded = load_or_init_gateway_env(config_path, |k| std::env::var(k).ok())
        .map_err(|e| e.to_string())?;
    let provider_override: Option<Arc<dyn ModelProvider>> =
        if loaded.ensure_startup_ready().is_err() {
            Some(Arc::new(ScriptedModelProvider::new()))
        } else {
            None
        };
    let lock_dir = args
        .data_dir
        .clone()
        .unwrap_or_else(|| loaded.paths.data_dir.clone());
    let data_dir_lock = match acquire_data_dir_lock(&lock_dir) {
        Ok(lock) => lock,
        Err(LockError::Held(held)) => {
            let who = held
                .pid
                .map_or_else(|| "another process".to_owned(), |pid| format!("pid {pid}"));
            let _ = writeln!(
                err,
                "error: data dir '{}' is already hosted by {who} (lock '{}'). Stop that process first.",
                lock_dir.display(),
                held.path.display()
            );
            let _ = err.flush();
            return Ok(1);
        }
        Err(other) => return Err(format!("failed to take the data-dir lock: {other}")),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to start tokio runtime: {e}"))?;
    let config_dir = loaded
        .paths
        .config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| Some(std::path::PathBuf::from(".")));
    let rbac_enabled = loaded.config.rbac.is_some();
    let plugin_env =
        load_plugin_env_secrets(&loaded.paths.secrets_path).map_err(|e| e.to_string())?;
    let with_plugins = args.with_plugins;
    let no_open = args.no_open;
    let web_port = args.port;
    let dev_proxy = args.dev_proxy.clone();

    rt.block_on(async move {
        let known_actors: Vec<ActorId> = loaded
            .config
            .persons
            .iter()
            .map(|p| p.actor_id.clone())
            .collect();
        let BootedGateway {
            runtime,
            store_dir,
            owner_actor,
            cfg,
            clock,
            _embed_sidecar,
            ..
        } = boot_gateway_runtime(
            &loaded,
            BootGatewayParams {
                data_dir: args.data_dir,
                known_actors,
                provider_override,
                json_mode: false,
            },
            |doors| doors,
            err,
        )
        .await?;
        let env_ctx = PluginEnvContext {
            config_dir,
            data_dir: Some(store_dir.clone()),
            rbac_enabled,
            plugin_env,
        };
        let handle = runtime.handle();
        let clock_dyn: Arc<dyn Clock> = clock;
        let runlog = RunLog::new(
            Arc::clone(&clock_dyn),
            handle.diagnostics().clone(),
            Some(RunLog::default_file(&store_dir)),
        );
        runlog.attach_diagnostics(handle.diagnostics());
        let supervisor = PluginSupervisor::new(
            handle.clone(),
            env_ctx,
            Arc::clone(&clock_dyn),
            runlog.clone(),
            RestartPolicy::default(),
            loaded.config.effective_plugins(),
        );
        let owner = Arc::new(GatewayOwner::new(OwnerParams {
            handle: handle.clone(),
            supervisor: supervisor.clone(),
            runlog: runlog.clone(),
            mode: OwnerMode::Serve,
            config: cfg,
            config_path: loaded.paths.config_path.clone(),
            secrets_path: loaded.paths.secrets_path.clone(),
            data_dir: store_dir.clone(),
            owner_actor,
        }));
        let admin = AdminServer::start(&data_dir_lock, &store_dir, Arc::clone(&owner))
            .await
            .map_err(|e| format!("failed to serve the admin socket: {e}"))?;
        if with_plugins {
            supervisor.start_enabled().await;
        }
        let auth = Arc::new(AuthState::generate(web_port));
        let state = AppState::new(
            Arc::clone(&owner),
            Arc::clone(&auth),
            store_dir.clone(),
            dev_proxy,
        );
        let web = monoharness_web::start(
            state,
            WebConfig {
                port: web_port,
                dev_proxy: None,
            },
        )
        .await
        .map_err(|e| format!("failed to start web server: {e}"))?;
        writeln!(
            out,
            "MonoHarness WebUI: http://127.0.0.1:{}/auth/boot?t={}",
            web.port,
            web.auth.boot_token()
        )
        .map_err(|e| e.to_string())?;
        writeln!(out, "{}", web.boot_url).map_err(|e| e.to_string())?;
        writeln!(
            out,
            "monoharness web running (data_dir={}, with_plugins={})",
            store_dir.display(),
            with_plugins
        )
        .map_err(|e| e.to_string())?;
        let _ = out.flush();
        if !no_open {
            open_browser(&web.boot_url);
        }
        let _ = Duration::from_secs(0);
        wait_for_web_shutdown().await;
        web.shutdown().await;
        supervisor.shutdown().await;
        admin.shutdown();
        runtime.shutdown().await;
        if !matches!(owner.owner_actor().as_str(), "") {
            let _ = writeln!(err, "monoharness web shut down cleanly");
            let _ = err.flush();
        }
        Ok(0)
    })
}
