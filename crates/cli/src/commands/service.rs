//! `monoharness service` (`install`, `uninstall`, `status`, `print`) for
//! systemd (`--user`), OpenRC, and Windows Task Scheduler.

use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use serde_json::json;

use crate::common::write_json_pretty;
use crate::{ServiceArgs, ServicePlatformArg, ServiceSubcommand};

/// Concrete service manager target resolved from [`ServicePlatformArg`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServicePlatform {
    Systemd,
    Openrc,
    Windows,
}

impl ServicePlatform {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Openrc => "openrc",
            Self::Windows => "windows",
        }
    }
}

/// Captured command invocation record (also returned in `--dry-run` / `--json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceCommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

impl ServiceCommandSpec {
    #[must_use]
    fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
        }
    }

    #[must_use]
    fn display(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

/// Result of running an external service-manager command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Abstraction over external service-manager command execution for offline unit testing.
pub trait ServiceRunner {
    fn run(&self, spec: &ServiceCommandSpec) -> Result<CommandOutput, String>;
}

struct SystemRunner;

impl ServiceRunner for SystemRunner {
    fn run(&self, spec: &ServiceCommandSpec) -> Result<CommandOutput, String> {
        let output = Command::new(&spec.program)
            .args(&spec.args)
            .output()
            .map_err(|e| format!("failed to run '{}': {e}", spec.program))?;
        Ok(CommandOutput {
            exit_code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

/// Filesystem and environment context for service resolution and rendering.
#[derive(Debug, Clone)]
pub struct ServiceContext {
    pub binary_path: PathBuf,
    pub config_path: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub home_dir: Option<PathBuf>,
    pub openrc_system_dir: PathBuf,
    pub is_root: bool,
    pub is_windows: bool,
    pub has_systemd_runtime: bool,
    pub has_openrc_runtime: bool,
}

impl ServiceContext {
    fn from_env(config_path: Option<&Path>) -> Result<Self, String> {
        let binary_path = std::env::current_exe()
            .ok()
            .map(|p| {
                // Canonicalize when possible so symlinks like `mono` resolve cleanly or keep path.
                fs::canonicalize(&p).unwrap_or(p)
            })
            .unwrap_or_else(|| PathBuf::from("monoharness"));

        let resolved_config = config_path.map(|p| {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                std::env::current_dir().map_or_else(|_| p.to_path_buf(), |cwd| cwd.join(p))
            }
        });

        let xdg_config_home = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let home_dir = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);

        let is_windows = cfg!(windows);
        let has_systemd_runtime = !is_windows && Path::new("/run/systemd/system").exists();
        let has_openrc_runtime = !is_windows
            && (Path::new("/run/openrc").exists() || Path::new("/sbin/openrc-run").exists());

        let is_root = !is_windows
            && (std::env::var("EUID").ok().as_deref() == Some("0")
                || std::env::var("USER").ok().as_deref() == Some("root"));

        Ok(Self {
            binary_path,
            config_path: resolved_config,
            xdg_config_home,
            home_dir,
            openrc_system_dir: PathBuf::from("/etc/init.d"),
            is_root,
            is_windows,
            has_systemd_runtime,
            has_openrc_runtime,
        })
    }

    fn config_root(&self) -> Result<PathBuf, String> {
        if let Some(xdg) = &self.xdg_config_home {
            return Ok(xdg.clone());
        }
        if let Some(home) = &self.home_dir {
            return Ok(home.join(".config"));
        }
        Err("neither XDG_CONFIG_HOME nor HOME is set".to_owned())
    }
}

/// Validates `--name` to prevent path traversal, shell injection, or malformed unit names.
pub fn validate_service_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(
            "service --name must be 1..=64 characters of A-Z, a-z, 0-9, '-', '_', or '.'"
                .to_owned(),
        );
    }
    if trimmed.starts_with('.') || trimmed.contains("..") {
        return Err(format!(
            "invalid service name '{trimmed}': must not start with '.' or contain '..'"
        ));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(format!(
            "invalid service name '{trimmed}': allowed characters are A-Z, a-z, 0-9, '-', '_', '.'"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Resolves [`ServicePlatformArg`] to a concrete [`ServicePlatform`].
#[must_use]
pub fn resolve_platform(arg: ServicePlatformArg, ctx: &ServiceContext) -> ServicePlatform {
    match arg {
        ServicePlatformArg::Systemd => ServicePlatform::Systemd,
        ServicePlatformArg::Openrc => ServicePlatform::Openrc,
        ServicePlatformArg::Windows => ServicePlatform::Windows,
        ServicePlatformArg::Auto => {
            if ctx.is_windows {
                ServicePlatform::Windows
            } else if ctx.has_openrc_runtime && !ctx.has_systemd_runtime {
                ServicePlatform::Openrc
            } else {
                ServicePlatform::Systemd
            }
        }
    }
}

/// Escapes a single argument for a systemd `ExecStart=` line (`systemd.syntax(7)`).
#[must_use]
pub fn systemd_quote_arg(arg: &str) -> String {
    let needs_quote = arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '$' | ';'));
    if !needs_quote {
        return arg.to_owned();
    }
    let escaped = arg
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "$$");
    format!("\"{escaped}\"")
}

/// Escapes a value for use inside POSIX double quotes (`"..."`).
#[must_use]
pub fn posix_double_quote_inner(arg: &str) -> String {
    arg.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('$', "\\$")
        .replace('`', "\\`")
}

/// Escapes a value for a POSIX single-quoted token (`'...'`).
#[must_use]
pub fn posix_single_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':'))
    {
        return arg.to_owned();
    }
    format!("'{}'", arg.replace('\'', "'\\''"))
}

/// Escapes a value for a PowerShell single-quoted string literal (`'...'`).
#[must_use]
pub fn ps_single_quote(arg: &str) -> String {
    format!("'{}'", arg.replace('\'', "''"))
}

/// Escapes a Windows `cmd` / `schtasks /TR` argument token.
#[must_use]
pub fn windows_quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c.is_whitespace() || c == '"') {
        return arg.to_owned();
    }
    format!("\"{}\"", arg.replace('"', "\\\""))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct GeneratedService {
    platform: ServicePlatform,
    name: String,
    target_path: Option<PathBuf>,
    content: String,
    install_commands: Vec<ServiceCommandSpec>,
    uninstall_commands: Vec<ServiceCommandSpec>,
    status_command: ServiceCommandSpec,
    executable: bool,
}

fn serve_args_vec(config_path: Option<&Path>) -> Vec<String> {
    let mut args = vec!["serve".to_owned()];
    if let Some(cfg) = config_path {
        args.push("--config".to_owned());
        args.push(cfg.display().to_string());
    }
    args
}

fn build_service_spec(
    platform: ServicePlatform,
    name: &str,
    ctx: &ServiceContext,
) -> Result<GeneratedService, String> {
    let bin_str = ctx.binary_path.display().to_string();
    let serve_args = serve_args_vec(ctx.config_path.as_deref());

    match platform {
        ServicePlatform::Systemd => {
            let unit_name = format!("{name}.service");
            let unit_path = ctx
                .config_root()?
                .join("systemd")
                .join("user")
                .join(&unit_name);

            let mut exec_tokens = vec![systemd_quote_arg(&bin_str)];
            for arg in &serve_args {
                exec_tokens.push(systemd_quote_arg(arg));
            }
            let exec_start = exec_tokens.join(" ");

            let mut content = String::new();
            let _ = writeln!(content, "[Unit]");
            let _ = writeln!(content, "Description=MonoHarness Gateway Daemon ({name})");
            let _ = writeln!(content, "After=network-online.target");
            let _ = writeln!(content, "Wants=network-online.target");
            let _ = writeln!(content);
            let _ = writeln!(content, "[Service]");
            let _ = writeln!(content, "Type=simple");
            let _ = writeln!(content, "ExecStart={exec_start}");
            let _ = writeln!(content, "Restart=on-failure");
            let _ = writeln!(content, "RestartSec=5");
            let _ = writeln!(content);
            let _ = writeln!(content, "[Install]");
            let _ = writeln!(content, "WantedBy=default.target");

            let install_commands = vec![
                ServiceCommandSpec::new(
                    "systemctl",
                    vec!["--user".to_owned(), "daemon-reload".to_owned()],
                ),
                ServiceCommandSpec::new(
                    "systemctl",
                    vec![
                        "--user".to_owned(),
                        "enable".to_owned(),
                        "--now".to_owned(),
                        unit_name.clone(),
                    ],
                ),
            ];
            let uninstall_commands = vec![
                ServiceCommandSpec::new(
                    "systemctl",
                    vec![
                        "--user".to_owned(),
                        "disable".to_owned(),
                        "--now".to_owned(),
                        unit_name.clone(),
                    ],
                ),
                ServiceCommandSpec::new(
                    "systemctl",
                    vec!["--user".to_owned(), "daemon-reload".to_owned()],
                ),
            ];
            let status_command = ServiceCommandSpec::new(
                "systemctl",
                vec!["--user".to_owned(), "is-active".to_owned(), unit_name],
            );

            Ok(GeneratedService {
                platform,
                name: name.to_owned(),
                target_path: Some(unit_path),
                content,
                install_commands,
                uninstall_commands,
                status_command,
                executable: false,
            })
        }
        ServicePlatform::Openrc => {
            let (script_path, user_flag, pid_path) = if ctx.is_root {
                (
                    ctx.openrc_system_dir.join(name),
                    false,
                    format!("/run/{name}.pid"),
                )
            } else {
                (
                    ctx.config_root()?.join("rc").join("init.d").join(name),
                    true,
                    format!("/run/user/$(id -u)/{name}.pid"),
                )
            };

            let cmd_args_joined = serve_args
                .iter()
                .map(|a| posix_single_quote(a))
                .collect::<Vec<_>>()
                .join(" ");

            let mut content = String::new();
            let _ = writeln!(content, "#!/sbin/openrc-run");
            let _ = writeln!(content);
            let _ = writeln!(
                content,
                "description=\"MonoHarness Gateway Daemon ({})\"",
                posix_double_quote_inner(name)
            );
            let _ = writeln!(
                content,
                "command=\"{}\"",
                posix_double_quote_inner(&bin_str)
            );
            let _ = writeln!(
                content,
                "command_args=\"{}\"",
                posix_double_quote_inner(&cmd_args_joined)
            );
            let _ = writeln!(content, "command_background=true");
            let _ = writeln!(content, "pidfile=\"{pid_path}\"");
            let _ = writeln!(content);
            let _ = writeln!(content, "depend() {{");
            let _ = writeln!(content, "\tneed net");
            let _ = writeln!(content, "}}");

            let rc_update_add = if user_flag {
                vec![
                    "--user".to_owned(),
                    "add".to_owned(),
                    name.to_owned(),
                    "default".to_owned(),
                ]
            } else {
                vec!["add".to_owned(), name.to_owned(), "default".to_owned()]
            };
            let rc_service_start = if user_flag {
                vec!["--user".to_owned(), name.to_owned(), "start".to_owned()]
            } else {
                vec![name.to_owned(), "start".to_owned()]
            };
            let rc_service_stop = if user_flag {
                vec!["--user".to_owned(), name.to_owned(), "stop".to_owned()]
            } else {
                vec![name.to_owned(), "stop".to_owned()]
            };
            let rc_update_del = if user_flag {
                vec![
                    "--user".to_owned(),
                    "del".to_owned(),
                    name.to_owned(),
                    "default".to_owned(),
                ]
            } else {
                vec!["del".to_owned(), name.to_owned(), "default".to_owned()]
            };
            let rc_service_status = if user_flag {
                vec!["--user".to_owned(), name.to_owned(), "status".to_owned()]
            } else {
                vec![name.to_owned(), "status".to_owned()]
            };

            Ok(GeneratedService {
                platform,
                name: name.to_owned(),
                target_path: Some(script_path),
                content,
                install_commands: vec![
                    ServiceCommandSpec::new("rc-update", rc_update_add),
                    ServiceCommandSpec::new("rc-service", rc_service_start),
                ],
                uninstall_commands: vec![
                    ServiceCommandSpec::new("rc-service", rc_service_stop),
                    ServiceCommandSpec::new("rc-update", rc_update_del),
                ],
                status_command: ServiceCommandSpec::new("rc-service", rc_service_status),
                executable: true,
            })
        }
        ServicePlatform::Windows => {
            let mut tr_tokens = vec![windows_quote_arg(&bin_str)];
            for arg in &serve_args {
                tr_tokens.push(windows_quote_arg(arg));
            }
            let tr_cmd = tr_tokens.join(" ");

            let args_ps = serve_args
                .iter()
                .map(|a| windows_quote_arg(a))
                .collect::<Vec<_>>()
                .join(" ");

            let mut content = String::new();
            let _ = writeln!(
                content,
                "# MonoHarness Windows Task Scheduler registration ({name})"
            );
            let _ = writeln!(
                content,
                "$action = New-ScheduledTaskAction -Execute {} -Argument {}",
                ps_single_quote(&bin_str),
                ps_single_quote(&args_ps)
            );
            let _ = writeln!(content, "$trigger = New-ScheduledTaskTrigger -AtLogOn");
            let _ = writeln!(
                content,
                "$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)"
            );
            let _ = writeln!(
                content,
                "Register-ScheduledTask -TaskName {} -Action $action -Trigger $trigger -Settings $settings -Force",
                ps_single_quote(name)
            );

            let install_commands = vec![ServiceCommandSpec::new(
                "schtasks",
                vec![
                    "/Create".to_owned(),
                    "/F".to_owned(),
                    "/TN".to_owned(),
                    name.to_owned(),
                    "/SC".to_owned(),
                    "ONLOGON".to_owned(),
                    "/TR".to_owned(),
                    tr_cmd,
                ],
            )];
            let uninstall_commands = vec![ServiceCommandSpec::new(
                "schtasks",
                vec![
                    "/Delete".to_owned(),
                    "/F".to_owned(),
                    "/TN".to_owned(),
                    name.to_owned(),
                ],
            )];
            let status_command = ServiceCommandSpec::new(
                "schtasks",
                vec![
                    "/Query".to_owned(),
                    "/TN".to_owned(),
                    name.to_owned(),
                    "/FO".to_owned(),
                    "LIST".to_owned(),
                ],
            );

            Ok(GeneratedService {
                platform,
                name: name.to_owned(),
                target_path: None,
                content,
                install_commands,
                uninstall_commands,
                status_command,
                executable: false,
            })
        }
    }
}

fn write_service_file(spec: &GeneratedService) -> Result<(), String> {
    let Some(path) = &spec.target_path else {
        return Ok(());
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create service directory '{}': {e}",
                parent.display()
            )
        })?;
    }
    fs::write(path, &spec.content).map_err(|e| {
        format!(
            "failed to write service definition '{}': {e}",
            path.display()
        )
    })?;
    #[cfg(unix)]
    if spec.executable {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).map_err(|e| {
            format!(
                "failed to set executable permissions on '{}': {e}",
                path.display()
            )
        })?;
    }
    Ok(())
}

fn execute_commands(
    cmds: &[ServiceCommandSpec],
    runner: &dyn ServiceRunner,
    ignore_errors: bool,
) -> Result<Vec<String>, String> {
    let mut notes = Vec::new();
    for cmd in cmds {
        let out = runner.run(cmd)?;
        if out.exit_code != 0 {
            let msg = if out.stderr.is_empty() {
                format!("'{}' exited with status {}", cmd.display(), out.exit_code)
            } else {
                format!(
                    "'{}' exited with status {}: {}",
                    cmd.display(),
                    out.exit_code,
                    out.stderr
                )
            };
            if ignore_errors {
                notes.push(msg);
            } else {
                return Err(msg);
            }
        }
    }
    Ok(notes)
}

fn cmd_service_print(
    spec: &GeneratedService,
    json_mode: bool,
    out: &mut dyn Write,
) -> Result<u8, String> {
    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "status": "ok",
                "action": "print",
                "platform": spec.platform.as_str(),
                "name": spec.name,
                "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                "content": spec.content,
            }),
        )?;
    } else {
        write!(out, "{}", spec.content).map_err(|e| e.to_string())?;
    }
    Ok(0)
}

fn cmd_service_install(
    spec: &GeneratedService,
    dry_run: bool,
    json_mode: bool,
    runner: &dyn ServiceRunner,
    out: &mut dyn Write,
) -> Result<u8, String> {
    if !dry_run {
        write_service_file(spec)?;
        execute_commands(&spec.install_commands, runner, false)?;
    }

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "status": if dry_run { "dry_run" } else { "installed" },
                "action": "install",
                "dry_run": dry_run,
                "platform": spec.platform.as_str(),
                "name": spec.name,
                "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                "commands": spec.install_commands,
                "content": spec.content,
            }),
        )?;
    } else if dry_run {
        writeln!(
            out,
            "[dry-run] platform={} name={}",
            spec.platform.as_str(),
            spec.name
        )
        .map_err(|e| e.to_string())?;
        if let Some(p) = &spec.target_path {
            writeln!(out, "[dry-run] would write {}", p.display()).map_err(|e| e.to_string())?;
        }
        for cmd in &spec.install_commands {
            writeln!(out, "[dry-run] would run: {}", cmd.display()).map_err(|e| e.to_string())?;
        }
        writeln!(out, "\n{}", spec.content.trim_end()).map_err(|e| e.to_string())?;
    } else {
        match &spec.target_path {
            Some(p) => writeln!(
                out,
                "installed {} service '{}' at {}",
                spec.platform.as_str(),
                spec.name,
                p.display()
            )
            .map_err(|e| e.to_string())?,
            None => writeln!(
                out,
                "installed {} service '{}'",
                spec.platform.as_str(),
                spec.name
            )
            .map_err(|e| e.to_string())?,
        }
    }
    Ok(0)
}

fn cmd_service_uninstall(
    spec: &GeneratedService,
    dry_run: bool,
    json_mode: bool,
    runner: &dyn ServiceRunner,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let mut warnings = Vec::new();
    let mut removed_file = false;
    if !dry_run {
        match spec.platform {
            ServicePlatform::Windows => {
                // On Windows Task Scheduler, failing when task doesn't exist is reported as warning.
                warnings.extend(execute_commands(&spec.uninstall_commands, runner, true)?);
            }
            ServicePlatform::Systemd | ServicePlatform::Openrc => {
                // Disable/stop before removing unit file; ignore stop error if not currently running.
                if let Some((first, rest)) = spec.uninstall_commands.split_first() {
                    warnings.extend(execute_commands(std::slice::from_ref(first), runner, true)?);
                    if let Some(path) = &spec.target_path
                        && path.exists()
                    {
                        fs::remove_file(path).map_err(|e| {
                            format!("failed to remove service file '{}': {e}", path.display())
                        })?;
                        removed_file = true;
                    }
                    warnings.extend(execute_commands(rest, runner, true)?);
                }
            }
        }
    }

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "status": if dry_run { "dry_run" } else { "uninstalled" },
                "action": "uninstall",
                "dry_run": dry_run,
                "platform": spec.platform.as_str(),
                "name": spec.name,
                "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                "removed_file": removed_file,
                "commands": spec.uninstall_commands,
                "warnings": warnings,
            }),
        )?;
    } else if dry_run {
        writeln!(
            out,
            "[dry-run] platform={} name={}",
            spec.platform.as_str(),
            spec.name
        )
        .map_err(|e| e.to_string())?;
        for cmd in &spec.uninstall_commands {
            writeln!(out, "[dry-run] would run: {}", cmd.display()).map_err(|e| e.to_string())?;
        }
        if let Some(p) = &spec.target_path {
            writeln!(out, "[dry-run] would remove {}", p.display()).map_err(|e| e.to_string())?;
        }
    } else {
        writeln!(
            out,
            "uninstalled {} service '{}'",
            spec.platform.as_str(),
            spec.name
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(0)
}

fn cmd_service_status(
    spec: &GeneratedService,
    dry_run: bool,
    json_mode: bool,
    runner: &dyn ServiceRunner,
    out: &mut dyn Write,
) -> Result<u8, String> {
    if dry_run {
        if json_mode {
            write_json_pretty(
                out,
                &json!({
                    "status": "dry_run",
                    "action": "status",
                    "dry_run": true,
                    "platform": spec.platform.as_str(),
                    "name": spec.name,
                    "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                    "commands": [&spec.status_command],
                }),
            )?;
        } else {
            writeln!(
                out,
                "[dry-run] would run: {}",
                spec.status_command.display()
            )
            .map_err(|e| e.to_string())?;
        }
        return Ok(0);
    }

    let file_exists = spec.target_path.as_ref().map(|p| p.exists());
    let cmd_res = runner.run(&spec.status_command);
    let (installed, active, detail) = match cmd_res {
        Ok(res) => {
            let is_active = res.exit_code == 0;
            let is_installed = match file_exists {
                Some(exists) => exists,
                None => res.exit_code == 0,
            };
            let detail = if !res.stdout.is_empty() {
                res.stdout
            } else if !res.stderr.is_empty() {
                res.stderr
            } else if is_active {
                "active".to_owned()
            } else if is_installed {
                "inactive".to_owned()
            } else {
                "not_installed".to_owned()
            };
            (is_installed, is_active, detail)
        }
        Err(e) => (file_exists.unwrap_or(false), false, e),
    };

    if json_mode {
        write_json_pretty(
            out,
            &json!({
                "platform": spec.platform.as_str(),
                "name": spec.name,
                "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                "installed": installed,
                "active": active,
                "detail": detail,
            }),
        )?;
    } else {
        writeln!(
            out,
            "platform={} name={} installed={} active={} detail={}",
            spec.platform.as_str(),
            spec.name,
            installed,
            active,
            detail
        )
        .map_err(|e| e.to_string())?;
        if let Some(p) = &spec.target_path {
            writeln!(out, "  path: {}", p.display()).map_err(|e| e.to_string())?;
        }
    }
    Ok(0)
}

/// Core testable entry point for `monoharness service`.
pub fn execute_service_with(
    args: ServiceArgs,
    json_mode: bool,
    ctx: &ServiceContext,
    runner: &dyn ServiceRunner,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let name = validate_service_name(&args.name)?;
    let platform = resolve_platform(args.platform, ctx);
    let spec = build_service_spec(platform, &name, ctx)?;

    match args.action {
        ServiceSubcommand::Print => cmd_service_print(&spec, json_mode, out),
        ServiceSubcommand::Install => {
            cmd_service_install(&spec, args.dry_run, json_mode, runner, out)
        }
        ServiceSubcommand::Uninstall => {
            cmd_service_uninstall(&spec, args.dry_run, json_mode, runner, out)
        }
        ServiceSubcommand::Status => {
            cmd_service_status(&spec, args.dry_run, json_mode, runner, out)
        }
    }
}

pub(crate) fn cmd_service(
    config_path: Option<&Path>,
    json_mode: bool,
    args: ServiceArgs,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let ctx = ServiceContext::from_env(config_path)?;
    execute_service_with(args, json_mode, &ctx, &SystemRunner, out)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use tempfile::TempDir;

    use super::*;

    struct MockRunner {
        calls: RefCell<Vec<ServiceCommandSpec>>,
        responses: RefCell<Vec<Result<CommandOutput, String>>>,
    }

    impl MockRunner {
        fn new(responses: Vec<Result<CommandOutput, String>>) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                responses: RefCell::new(responses),
            }
        }

        fn ok_all() -> Self {
            Self::new(Vec::new())
        }
    }

    impl ServiceRunner for MockRunner {
        fn run(&self, spec: &ServiceCommandSpec) -> Result<CommandOutput, String> {
            self.calls.borrow_mut().push(spec.clone());
            let mut q = self.responses.borrow_mut();
            if q.is_empty() {
                Ok(CommandOutput {
                    exit_code: 0,
                    stdout: "active".to_owned(),
                    stderr: String::new(),
                })
            } else {
                q.remove(0)
            }
        }
    }

    fn test_ctx(tmp: &TempDir) -> ServiceContext {
        ServiceContext {
            binary_path: PathBuf::from("/usr/local/bin/monoharness"),
            config_path: None,
            xdg_config_home: Some(tmp.path().join("cfg")),
            home_dir: Some(tmp.path().join("home")),
            openrc_system_dir: tmp.path().join("etc-init-d"),
            is_root: false,
            is_windows: false,
            has_systemd_runtime: true,
            has_openrc_runtime: false,
        }
    }

    #[test]
    fn validates_service_name_and_rejects_traversal() {
        assert_eq!(validate_service_name("monoharness").unwrap(), "monoharness");
        assert_eq!(
            validate_service_name("mono-prod_1.test").unwrap(),
            "mono-prod_1.test"
        );
        assert!(validate_service_name("").is_err());
        assert!(validate_service_name("../evil").is_err());
        assert!(validate_service_name("bad/name").is_err());
        assert!(validate_service_name("bad name").is_err());
        assert!(validate_service_name(".hidden").is_err());
    }

    #[test]
    fn resolves_auto_platform_deterministically() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_ctx(&tmp);
        assert_eq!(
            resolve_platform(ServicePlatformArg::Auto, &ctx),
            ServicePlatform::Systemd
        );

        ctx.has_systemd_runtime = false;
        ctx.has_openrc_runtime = true;
        assert_eq!(
            resolve_platform(ServicePlatformArg::Auto, &ctx),
            ServicePlatform::Openrc
        );

        ctx.is_windows = true;
        assert_eq!(
            resolve_platform(ServicePlatformArg::Auto, &ctx),
            ServicePlatform::Windows
        );
    }

    #[test]
    fn escaping_helpers_quote_spaces_and_special_chars() {
        assert_eq!(systemd_quote_arg("/usr/bin/mono"), "/usr/bin/mono");
        assert_eq!(
            systemd_quote_arg("/opt/My App/mono$1.toml"),
            "\"/opt/My App/mono$$1.toml\""
        );
        assert_eq!(
            posix_double_quote_inner("/opt/My \"App\"/$HOME"),
            "/opt/My \\\"App\\\"/\\$HOME"
        );
        assert_eq!(
            ps_single_quote("C:\\Bob's\\mono.exe"),
            "'C:\\Bob''s\\mono.exe'"
        );
        assert_eq!(
            windows_quote_arg("C:\\Program Files\\Mono\\mono.exe"),
            "\"C:\\Program Files\\Mono\\mono.exe\""
        );
    }

    #[test]
    fn systemd_print_install_status_and_uninstall_work_cleanly() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_ctx(&tmp);
        ctx.binary_path = PathBuf::from("/opt/My Bin/monoharness");
        ctx.config_path = Some(PathBuf::from("/etc/mono/my config.toml"));

        let runner = MockRunner::ok_all();
        let mut out = Vec::new();
        let code = execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Systemd,
                dry_run: false,
                name: "mono-test".to_owned(),
                action: ServiceSubcommand::Print,
            },
            false,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(runner.calls.borrow().is_empty());
        let printed = String::from_utf8(out).unwrap();
        assert!(printed.contains(
            "ExecStart=\"/opt/My Bin/monoharness\" serve --config \"/etc/mono/my config.toml\""
        ));
        assert!(printed.contains("Restart=on-failure"));
        assert!(printed.contains("RestartSec=5"));
        assert!(printed.contains("WantedBy=default.target"));

        // Install writes unit file and calls systemctl --user daemon-reload + enable --now.
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Systemd,
                dry_run: false,
                name: "mono-test".to_owned(),
                action: ServiceSubcommand::Install,
            },
            false,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        let unit_path = tmp.path().join("cfg/systemd/user/mono-test.service");
        assert!(unit_path.exists());
        let calls = runner.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].args, vec!["--user", "daemon-reload"]);
        assert_eq!(
            calls[1].args,
            vec!["--user", "enable", "--now", "mono-test.service"]
        );
        drop(calls);

        // Status JSON
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Systemd,
                dry_run: false,
                name: "mono-test".to_owned(),
                action: ServiceSubcommand::Status,
            },
            true,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        let status_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(status_json["installed"], true);
        assert_eq!(status_json["active"], true);
        assert_eq!(status_json["platform"], "systemd");

        // Uninstall disables, removes file, and daemon-reloads.
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Systemd,
                dry_run: false,
                name: "mono-test".to_owned(),
                action: ServiceSubcommand::Uninstall,
            },
            true,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        assert!(!unit_path.exists());
        let uninstall_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(uninstall_json["status"], "uninstalled");
        assert_eq!(uninstall_json["removed_file"], true);
    }

    #[test]
    fn openrc_dry_run_and_install_generate_expected_script() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_ctx(&tmp);
        ctx.is_root = true;
        ctx.config_path = Some(PathBuf::from("/etc/monoharness/monoharness.toml"));

        let runner = MockRunner::ok_all();
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Openrc,
                dry_run: true,
                name: "monoharness".to_owned(),
                action: ServiceSubcommand::Install,
            },
            true,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        assert!(
            runner.calls.borrow().is_empty(),
            "dry-run must not invoke runner"
        );
        let script_path = tmp.path().join("etc-init-d/monoharness");
        assert!(!script_path.exists(), "dry-run must not write file");
        let payload: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(payload["status"], "dry_run");
        assert_eq!(payload["platform"], "openrc");
        let content = payload["content"].as_str().unwrap();
        assert!(content.starts_with("#!/sbin/openrc-run\n"));
        assert!(content.contains("command=\"/usr/local/bin/monoharness\""));
        assert!(
            content.contains("command_args=\"serve --config /etc/monoharness/monoharness.toml\"")
        );
        assert!(content.contains("command_background=true"));
        assert!(content.contains("need net"));

        // Actual install writes executable script & runs rc-update + rc-service.
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Openrc,
                dry_run: false,
                name: "monoharness".to_owned(),
                action: ServiceSubcommand::Install,
            },
            false,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        assert!(script_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&script_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        let calls = runner.calls.borrow();
        assert_eq!(calls[0].program, "rc-update");
        assert_eq!(calls[0].args, vec!["add", "monoharness", "default"]);
        assert_eq!(calls[1].program, "rc-service");
        assert_eq!(calls[1].args, vec!["monoharness", "start"]);
    }

    #[test]
    fn windows_print_install_uninstall_and_status_json() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_ctx(&tmp);
        ctx.is_windows = true;
        ctx.binary_path = PathBuf::from("C:\\Program Files\\MonoHarness\\monoharness.exe");
        ctx.config_path = Some(PathBuf::from("C:\\Users\\Alice's\\mono.toml"));

        let runner = MockRunner::new(vec![
            Ok(CommandOutput {
                exit_code: 0,
                stdout: "SUCCESS".to_owned(),
                stderr: String::new(),
            }),
            Ok(CommandOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: "ERROR: The system cannot find the file specified.".to_owned(),
            }),
        ]);

        // Print emits PowerShell script with proper single-quote escaping.
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Windows,
                dry_run: false,
                name: "monoharness".to_owned(),
                action: ServiceSubcommand::Print,
            },
            false,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        let ps_script = String::from_utf8(out).unwrap();
        assert!(ps_script.contains("Register-ScheduledTask -TaskName 'monoharness'"));
        assert!(ps_script.contains("'C:\\Program Files\\MonoHarness\\monoharness.exe'"));
        assert!(ps_script.contains("'serve --config C:\\Users\\Alice''s\\mono.toml'"));

        // Install invokes schtasks /Create.
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Windows,
                dry_run: false,
                name: "monoharness".to_owned(),
                action: ServiceSubcommand::Install,
            },
            true,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        let calls = runner.calls.borrow();
        assert_eq!(calls[0].program, "schtasks");
        assert_eq!(calls[0].args[0], "/Create");
        assert_eq!(calls[0].args[3], "monoharness");
        assert_eq!(calls[0].args[5], "ONLOGON");
        drop(calls);

        // Status when missing reports installed=false, active=false.
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Windows,
                dry_run: false,
                name: "monoharness".to_owned(),
                action: ServiceSubcommand::Status,
            },
            true,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        let st: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(st["installed"], false);
        assert_eq!(st["active"], false);

        // Uninstall dry-run emits schtasks /Delete without calling runner.
        let calls_before = runner.calls.borrow().len();
        let mut out = Vec::new();
        execute_service_with(
            ServiceArgs {
                platform: ServicePlatformArg::Windows,
                dry_run: true,
                name: "monoharness".to_owned(),
                action: ServiceSubcommand::Uninstall,
            },
            true,
            &ctx,
            &runner,
            &mut out,
        )
        .unwrap();
        assert_eq!(runner.calls.borrow().len(), calls_before);
        let uninst: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(uninst["commands"][0]["program"], "schtasks");
        assert_eq!(uninst["commands"][0]["args"][0], "/Delete");
    }

    #[test]
    fn clap_parses_service_flags_before_and_after_subcommand() {
        use clap::Parser;

        let cli1 = crate::Cli::try_parse_from([
            "monoharness",
            "--config",
            "/tmp/m.toml",
            "--json",
            "service",
            "install",
            "--platform",
            "systemd",
            "--dry-run",
            "--name",
            "mono-dev",
        ])
        .unwrap();
        assert_eq!(cli1.config, Some(PathBuf::from("/tmp/m.toml")));
        assert!(cli1.json);
        let Some(crate::Commands::Service(s1)) = cli1.command else {
            panic!("expected Service");
        };
        assert_eq!(s1.platform, ServicePlatformArg::Systemd);
        assert!(s1.dry_run);
        assert_eq!(s1.name, "mono-dev");
        assert!(matches!(s1.action, ServiceSubcommand::Install));

        let cli2 = crate::Cli::try_parse_from([
            "monoharness",
            "service",
            "--platform",
            "openrc",
            "--dry-run",
            "print",
        ])
        .unwrap();
        let Some(crate::Commands::Service(s2)) = cli2.command else {
            panic!("expected Service");
        };
        assert_eq!(s2.platform, ServicePlatformArg::Openrc);
        assert!(s2.dry_run);
        assert_eq!(s2.name, "monoharness");
        assert!(matches!(s2.action, ServiceSubcommand::Print));
    }
}
