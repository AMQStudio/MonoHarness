//! `monoharness service` (`install`, `uninstall`, `status`, `print`) for
//! systemd (`--user`), OpenRC, and Windows Task Scheduler.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;
use serde_json::json;

use crate::common::write_json_pretty;
use crate::{ServiceArgs, ServicePlatformArg, ServiceSubcommand, ServiceTargetArg};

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

/// Resolved service selection (`backend`, `web`, or `both`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceTarget {
    Backend,
    Web,
    Both,
}

impl ServiceTarget {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Backend => "backend",
            Self::Web => "web",
            Self::Both => "both",
        }
    }
}

/// Role of an individual generated OS service unit/task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceRole {
    Backend,
    Web,
}

impl ServiceRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Backend => "backend",
            Self::Web => "web",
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
    pub is_interactive: bool,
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
            is_interactive: io::stdin().is_terminal() && io::stdout().is_terminal(),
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
    role: ServiceRole,
    name: String,
    target_path: Option<PathBuf>,
    content: String,
    install_commands: Vec<ServiceCommandSpec>,
    uninstall_commands: Vec<ServiceCommandSpec>,
    status_command: ServiceCommandSpec,
    executable: bool,
}

fn serve_args_vec(config_path: Option<&Path>) -> Vec<String> {
    let mut args = vec!["serve".to_owned(), "--allow-empty".to_owned()];
    if let Some(cfg) = config_path {
        args.push("--config".to_owned());
        args.push(cfg.display().to_string());
    }
    args
}

fn web_args_vec(port: u16, config_path: Option<&Path>) -> Vec<String> {
    let mut args = vec![
        "web".to_owned(),
        "--no-open".to_owned(),
        "--port".to_owned(),
        port.to_string(),
    ];
    if let Some(cfg) = config_path {
        args.push("--config".to_owned());
        args.push(cfg.display().to_string());
    }
    args
}

fn parse_target_choice(raw: &str) -> Option<ServiceTarget> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "1" || trimmed.eq_ignore_ascii_case("backend") {
        Some(ServiceTarget::Backend)
    } else if trimmed == "2" || trimmed.eq_ignore_ascii_case("both") {
        Some(ServiceTarget::Both)
    } else if trimmed == "3" || trimmed.eq_ignore_ascii_case("web") {
        Some(ServiceTarget::Web)
    } else {
        None
    }
}

fn prompt_service_target<R: BufRead>(
    reader: &mut R,
    out: &mut dyn Write,
) -> Result<ServiceTarget, String> {
    writeln!(
        out,
        "Choose which MonoHarness background service(s) to install:"
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  1. Backend only (recommended — 24/7 Gateway + plugins)"
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "  2. Backend + WebUI (24/7 Gateway + persistent WebUI)"
    )
    .map_err(|e| e.to_string())?;
    writeln!(out, "  3. WebUI only (persistent WebUI service)").map_err(|e| e.to_string())?;

    let mut line = String::new();
    loop {
        write!(out, "Select [1-3] (default 1): ").map_err(|e| e.to_string())?;
        out.flush().map_err(|e| e.to_string())?;
        line.clear();
        let bytes = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if bytes == 0 {
            return Err("aborted: no target selected on stdin".to_owned());
        }
        if let Some(target) = parse_target_choice(&line) {
            return Ok(target);
        }
        writeln!(
            out,
            "Invalid selection '{}'. Please enter 1, 2, or 3.",
            line.trim()
        )
        .map_err(|e| e.to_string())?;
    }
}

/// Resolves `--target` (prompting interactively on `install` in a TTY when omitted).
pub fn resolve_service_target<R: BufRead>(
    args: &ServiceArgs,
    json_mode: bool,
    ctx: &ServiceContext,
    reader: &mut R,
    out: &mut dyn Write,
) -> Result<ServiceTarget, String> {
    if let Some(target) = args.target {
        return Ok(match target {
            ServiceTargetArg::Backend => ServiceTarget::Backend,
            ServiceTargetArg::Web => ServiceTarget::Web,
            ServiceTargetArg::Both => ServiceTarget::Both,
        });
    }
    if matches!(args.action, ServiceSubcommand::Install)
        && ctx.is_interactive
        && !json_mode
        && !args.dry_run
    {
        return prompt_service_target(reader, out);
    }
    Ok(ServiceTarget::Backend)
}

fn build_single_service_spec(
    platform: ServicePlatform,
    role: ServiceRole,
    name: &str,
    cli_args: &[String],
    depends_on: Option<&str>,
    ctx: &ServiceContext,
) -> Result<GeneratedService, String> {
    let bin_str = ctx.binary_path.display().to_string();
    let description = match role {
        ServiceRole::Backend => format!("MonoHarness Gateway Daemon ({name})"),
        ServiceRole::Web => format!("MonoHarness WebUI ({name})"),
    };

    match platform {
        ServicePlatform::Systemd => {
            let unit_name = format!("{name}.service");
            let unit_path = ctx
                .config_root()?
                .join("systemd")
                .join("user")
                .join(&unit_name);

            let mut exec_tokens = vec![systemd_quote_arg(&bin_str)];
            for arg in cli_args {
                exec_tokens.push(systemd_quote_arg(arg));
            }
            let exec_start = exec_tokens.join(" ");

            let mut content = String::new();
            let _ = writeln!(content, "[Unit]");
            let _ = writeln!(content, "Description={description}");
            let _ = writeln!(content, "After=network-online.target");
            if let Some(dep) = depends_on {
                let _ = writeln!(content, "After={dep}.service");
            }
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
                role,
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

            let cmd_args_joined = cli_args
                .iter()
                .map(|a| posix_single_quote(a))
                .collect::<Vec<_>>()
                .join(" ");

            let mut content = String::new();
            let _ = writeln!(content, "#!/sbin/openrc-run");
            let _ = writeln!(content);
            let _ = writeln!(
                content,
                "description=\"{}\"",
                posix_double_quote_inner(&description)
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
            if let Some(dep) = depends_on {
                let _ = writeln!(content, "\tneed {dep}");
            }
            let _ = writeln!(content, "}}");

            let openrc_flag = |extra: &[&str]| -> Vec<String> {
                let mut v = if user_flag {
                    vec!["--user".to_owned()]
                } else {
                    Vec::new()
                };
                v.extend(extra.iter().map(|s| (*s).to_owned()));
                v
            };

            Ok(GeneratedService {
                platform,
                role,
                name: name.to_owned(),
                target_path: Some(script_path),
                content,
                install_commands: vec![
                    ServiceCommandSpec::new("rc-update", openrc_flag(&["add", name, "default"])),
                    ServiceCommandSpec::new("rc-service", openrc_flag(&[name, "start"])),
                ],
                uninstall_commands: vec![
                    ServiceCommandSpec::new("rc-service", openrc_flag(&[name, "stop"])),
                    ServiceCommandSpec::new("rc-update", openrc_flag(&["del", name, "default"])),
                ],
                status_command: ServiceCommandSpec::new(
                    "rc-service",
                    openrc_flag(&[name, "status"]),
                ),
                executable: true,
            })
        }
        ServicePlatform::Windows => {
            let mut tr_tokens = vec![windows_quote_arg(&bin_str)];
            for arg in cli_args {
                tr_tokens.push(windows_quote_arg(arg));
            }
            let tr_cmd = tr_tokens.join(" ");

            let args_ps = cli_args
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
                role,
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

fn build_service_specs(
    platform: ServicePlatform,
    base_name: &str,
    target: ServiceTarget,
    port: u16,
    ctx: &ServiceContext,
) -> Result<Vec<GeneratedService>, String> {
    let serve_args = serve_args_vec(ctx.config_path.as_deref());
    let web_args = web_args_vec(port, ctx.config_path.as_deref());

    match target {
        ServiceTarget::Backend => Ok(vec![build_single_service_spec(
            platform,
            ServiceRole::Backend,
            base_name,
            &serve_args,
            None,
            ctx,
        )?]),
        ServiceTarget::Web => {
            let web_name = validate_service_name(&format!("{base_name}-web"))?;
            Ok(vec![build_single_service_spec(
                platform,
                ServiceRole::Web,
                &web_name,
                &web_args,
                None,
                ctx,
            )?])
        }
        ServiceTarget::Both => {
            let web_name = validate_service_name(&format!("{base_name}-web"))?;
            let backend = build_single_service_spec(
                platform,
                ServiceRole::Backend,
                base_name,
                &serve_args,
                None,
                ctx,
            )?;
            let web = build_single_service_spec(
                platform,
                ServiceRole::Web,
                &web_name,
                &web_args,
                Some(base_name),
                ctx,
            )?;
            Ok(vec![backend, web])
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
        fs::set_permissions(path, fs::Permissions::from_mode(0o750)).map_err(|e| {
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
    target: ServiceTarget,
    specs: &[GeneratedService],
    json_mode: bool,
    out: &mut dyn Write,
) -> Result<u8, String> {
    if json_mode {
        if let [spec] = specs {
            write_json_pretty(
                out,
                &json!({
                    "status": "ok",
                    "action": "print",
                    "target": target.as_str(),
                    "platform": spec.platform.as_str(),
                    "name": spec.name,
                    "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                    "content": spec.content,
                }),
            )?;
        } else {
            let services: Vec<serde_json::Value> = specs
                .iter()
                .map(|spec| {
                    json!({
                        "role": spec.role.as_str(),
                        "name": spec.name,
                        "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                        "content": spec.content,
                    })
                })
                .collect();
            write_json_pretty(
                out,
                &json!({
                    "status": "ok",
                    "action": "print",
                    "target": target.as_str(),
                    "platform": specs[0].platform.as_str(),
                    "services": services,
                }),
            )?;
        }
    } else if let [spec] = specs {
        write!(out, "{}", spec.content).map_err(|e| e.to_string())?;
    } else {
        for (idx, spec) in specs.iter().enumerate() {
            if idx > 0 {
                writeln!(out).map_err(|e| e.to_string())?;
            }
            writeln!(out, "# === {} ({}) ===", spec.name, spec.role.as_str())
                .map_err(|e| e.to_string())?;
            write!(out, "{}", spec.content).map_err(|e| e.to_string())?;
        }
    }
    Ok(0)
}

fn install_one_service(
    spec: &GeneratedService,
    dry_run: bool,
    runner: &dyn ServiceRunner,
) -> Result<(), String> {
    if !dry_run {
        write_service_file(spec)?;
        execute_commands(&spec.install_commands, runner, false)?;
    }
    Ok(())
}

fn write_install_text(
    spec: &GeneratedService,
    dry_run: bool,
    out: &mut dyn Write,
) -> Result<(), String> {
    if dry_run {
        writeln!(
            out,
            "[dry-run] platform={} role={} name={}",
            spec.platform.as_str(),
            spec.role.as_str(),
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
                "installed {} {} service '{}' at {}",
                spec.platform.as_str(),
                spec.role.as_str(),
                spec.name,
                p.display()
            )
            .map_err(|e| e.to_string())?,
            None => writeln!(
                out,
                "installed {} {} service '{}'",
                spec.platform.as_str(),
                spec.role.as_str(),
                spec.name
            )
            .map_err(|e| e.to_string())?,
        }
    }
    Ok(())
}

fn cmd_service_install(
    target: ServiceTarget,
    specs: &[GeneratedService],
    dry_run: bool,
    json_mode: bool,
    runner: &dyn ServiceRunner,
    out: &mut dyn Write,
) -> Result<u8, String> {
    for spec in specs {
        install_one_service(spec, dry_run, runner)?;
    }

    if json_mode {
        if let [spec] = specs {
            write_json_pretty(
                out,
                &json!({
                    "status": if dry_run { "dry_run" } else { "installed" },
                    "action": "install",
                    "target": target.as_str(),
                    "dry_run": dry_run,
                    "platform": spec.platform.as_str(),
                    "name": spec.name,
                    "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                    "commands": spec.install_commands,
                    "content": spec.content,
                }),
            )?;
        } else {
            let services: Vec<serde_json::Value> = specs
                .iter()
                .map(|spec| {
                    json!({
                        "role": spec.role.as_str(),
                        "name": spec.name,
                        "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                        "commands": spec.install_commands,
                        "content": spec.content,
                    })
                })
                .collect();
            write_json_pretty(
                out,
                &json!({
                    "status": if dry_run { "dry_run" } else { "installed" },
                    "action": "install",
                    "target": target.as_str(),
                    "dry_run": dry_run,
                    "platform": specs[0].platform.as_str(),
                    "services": services,
                }),
            )?;
        }
    } else {
        for spec in specs {
            write_install_text(spec, dry_run, out)?;
        }
    }
    Ok(0)
}

fn uninstall_one_service(
    spec: &GeneratedService,
    dry_run: bool,
    runner: &dyn ServiceRunner,
) -> Result<(bool, Vec<String>), String> {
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
    Ok((removed_file, warnings))
}

fn cmd_service_uninstall(
    target: ServiceTarget,
    specs: &[GeneratedService],
    dry_run: bool,
    json_mode: bool,
    runner: &dyn ServiceRunner,
    out: &mut dyn Write,
) -> Result<u8, String> {
    // Uninstall dependent services (WebUI) before the backend service.
    let mut outcomes = Vec::with_capacity(specs.len());
    for spec in specs.iter().rev() {
        let (removed_file, warnings) = uninstall_one_service(spec, dry_run, runner)?;
        outcomes.push((spec, removed_file, warnings));
    }

    if json_mode {
        if let [(spec, removed_file, warnings)] = outcomes.as_slice() {
            write_json_pretty(
                out,
                &json!({
                    "status": if dry_run { "dry_run" } else { "uninstalled" },
                    "action": "uninstall",
                    "target": target.as_str(),
                    "dry_run": dry_run,
                    "platform": spec.platform.as_str(),
                    "name": spec.name,
                    "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                    "removed_file": removed_file,
                    "commands": spec.uninstall_commands,
                    "warnings": warnings,
                }),
            )?;
        } else {
            let services: Vec<serde_json::Value> = outcomes
                .iter()
                .map(|(spec, removed_file, warnings)| {
                    json!({
                        "role": spec.role.as_str(),
                        "name": spec.name,
                        "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                        "removed_file": removed_file,
                        "commands": spec.uninstall_commands,
                        "warnings": warnings,
                    })
                })
                .collect();
            write_json_pretty(
                out,
                &json!({
                    "status": if dry_run { "dry_run" } else { "uninstalled" },
                    "action": "uninstall",
                    "target": target.as_str(),
                    "dry_run": dry_run,
                    "platform": specs[0].platform.as_str(),
                    "services": services,
                }),
            )?;
        }
    } else {
        for (spec, _, _) in &outcomes {
            if dry_run {
                writeln!(
                    out,
                    "[dry-run] platform={} role={} name={}",
                    spec.platform.as_str(),
                    spec.role.as_str(),
                    spec.name
                )
                .map_err(|e| e.to_string())?;
                for cmd in &spec.uninstall_commands {
                    writeln!(out, "[dry-run] would run: {}", cmd.display())
                        .map_err(|e| e.to_string())?;
                }
                if let Some(p) = &spec.target_path {
                    writeln!(out, "[dry-run] would remove {}", p.display())
                        .map_err(|e| e.to_string())?;
                }
            } else {
                writeln!(
                    out,
                    "uninstalled {} {} service '{}'",
                    spec.platform.as_str(),
                    spec.role.as_str(),
                    spec.name
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(0)
}

fn query_one_status(spec: &GeneratedService, runner: &dyn ServiceRunner) -> (bool, bool, String) {
    let file_exists = spec.target_path.as_ref().map(|p| p.exists());
    match runner.run(&spec.status_command) {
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
    }
}

fn cmd_service_status(
    target: ServiceTarget,
    specs: &[GeneratedService],
    dry_run: bool,
    json_mode: bool,
    runner: &dyn ServiceRunner,
    out: &mut dyn Write,
) -> Result<u8, String> {
    if dry_run {
        if json_mode {
            if let [spec] = specs {
                write_json_pretty(
                    out,
                    &json!({
                        "status": "dry_run",
                        "action": "status",
                        "target": target.as_str(),
                        "dry_run": true,
                        "platform": spec.platform.as_str(),
                        "name": spec.name,
                        "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                        "commands": [&spec.status_command],
                    }),
                )?;
            } else {
                let services: Vec<serde_json::Value> = specs
                    .iter()
                    .map(|spec| {
                        json!({
                            "role": spec.role.as_str(),
                            "name": spec.name,
                            "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                            "commands": [&spec.status_command],
                        })
                    })
                    .collect();
                write_json_pretty(
                    out,
                    &json!({
                        "status": "dry_run",
                        "action": "status",
                        "target": target.as_str(),
                        "dry_run": true,
                        "platform": specs[0].platform.as_str(),
                        "services": services,
                    }),
                )?;
            }
        } else {
            for spec in specs {
                writeln!(
                    out,
                    "[dry-run] would run: {}",
                    spec.status_command.display()
                )
                .map_err(|e| e.to_string())?;
            }
        }
        return Ok(0);
    }

    let statuses: Vec<_> = specs
        .iter()
        .map(|spec| (spec, query_one_status(spec, runner)))
        .collect();

    if json_mode {
        if let [(spec, (installed, active, detail))] = statuses.as_slice() {
            write_json_pretty(
                out,
                &json!({
                    "platform": spec.platform.as_str(),
                    "target": target.as_str(),
                    "name": spec.name,
                    "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                    "installed": installed,
                    "active": active,
                    "detail": detail,
                }),
            )?;
        } else {
            let services: Vec<serde_json::Value> = statuses
                .iter()
                .map(|(spec, (installed, active, detail))| {
                    json!({
                        "role": spec.role.as_str(),
                        "name": spec.name,
                        "path": spec.target_path.as_ref().map(|p| p.display().to_string()),
                        "installed": installed,
                        "active": active,
                        "detail": detail,
                    })
                })
                .collect();
            write_json_pretty(
                out,
                &json!({
                    "platform": specs[0].platform.as_str(),
                    "target": target.as_str(),
                    "services": services,
                }),
            )?;
        }
    } else {
        for (spec, (installed, active, detail)) in &statuses {
            writeln!(
                out,
                "platform={} role={} name={} installed={} active={} detail={}",
                spec.platform.as_str(),
                spec.role.as_str(),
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
    }
    Ok(0)
}

/// Core testable entry point for `monoharness service` with an explicit input reader.
pub fn execute_service_with_io<R: BufRead>(
    args: ServiceArgs,
    json_mode: bool,
    ctx: &ServiceContext,
    runner: &dyn ServiceRunner,
    reader: &mut R,
    out: &mut dyn Write,
) -> Result<u8, String> {
    let name = validate_service_name(&args.name)?;
    let platform = resolve_platform(args.platform, ctx);
    let target = resolve_service_target(&args, json_mode, ctx, reader, out)?;
    let specs = build_service_specs(platform, &name, target, args.port, ctx)?;

    match args.action {
        ServiceSubcommand::Print => cmd_service_print(target, &specs, json_mode, out),
        ServiceSubcommand::Install => {
            cmd_service_install(target, &specs, args.dry_run, json_mode, runner, out)
        }
        ServiceSubcommand::Uninstall => {
            cmd_service_uninstall(target, &specs, args.dry_run, json_mode, runner, out)
        }
        ServiceSubcommand::Status => {
            cmd_service_status(target, &specs, args.dry_run, json_mode, runner, out)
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
    let mut stdin = io::stdin().lock();
    execute_service_with_io(args, json_mode, &ctx, &SystemRunner, &mut stdin, out)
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
            is_interactive: false,
        }
    }

    fn base_args(platform: ServicePlatformArg, action: ServiceSubcommand) -> ServiceArgs {
        ServiceArgs {
            platform,
            target: None,
            port: 3847,
            dry_run: false,
            name: "monoharness".to_owned(),
            action,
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
        let code = execute_service_with_io(
            ServiceArgs {
                name: "mono-test".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Print)
            },
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        assert_eq!(code, 0);
        assert!(runner.calls.borrow().is_empty());
        let printed = String::from_utf8(out).unwrap();
        assert!(printed.contains(
            "ExecStart=\"/opt/My Bin/monoharness\" serve --allow-empty --config \"/etc/mono/my config.toml\""
        ));
        assert!(printed.contains("Restart=on-failure"));
        assert!(printed.contains("RestartSec=5"));
        assert!(printed.contains("WantedBy=default.target"));

        // Install writes unit file and calls systemctl --user daemon-reload + enable --now.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                name: "mono-test".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Install)
            },
            false,
            &ctx,
            &runner,
            &mut io::empty(),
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
        execute_service_with_io(
            ServiceArgs {
                name: "mono-test".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Status)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let status_json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(status_json["installed"], true);
        assert_eq!(status_json["active"], true);
        assert_eq!(status_json["platform"], "systemd");
        assert_eq!(status_json["target"], "backend");

        // Uninstall disables, removes file, and daemon-reloads.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                name: "mono-test".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Uninstall)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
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
        execute_service_with_io(
            ServiceArgs {
                dry_run: true,
                ..base_args(ServicePlatformArg::Openrc, ServiceSubcommand::Install)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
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
        assert!(content.contains(
            "command_args=\"serve --allow-empty --config /etc/monoharness/monoharness.toml\""
        ));
        assert!(content.contains("command_background=true"));
        assert!(content.contains("need net"));

        // Actual install writes executable script & runs rc-update + rc-service.
        let mut out = Vec::new();
        execute_service_with_io(
            base_args(ServicePlatformArg::Openrc, ServiceSubcommand::Install),
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        assert!(script_path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&script_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o750);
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
        execute_service_with_io(
            base_args(ServicePlatformArg::Windows, ServiceSubcommand::Print),
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let ps_script = String::from_utf8(out).unwrap();
        assert!(ps_script.contains("Register-ScheduledTask -TaskName 'monoharness'"));
        assert!(ps_script.contains("'C:\\Program Files\\MonoHarness\\monoharness.exe'"));
        assert!(
            ps_script.contains("'serve --allow-empty --config C:\\Users\\Alice''s\\mono.toml'")
        );

        // Install invokes schtasks /Create.
        let mut out = Vec::new();
        execute_service_with_io(
            base_args(ServicePlatformArg::Windows, ServiceSubcommand::Install),
            true,
            &ctx,
            &runner,
            &mut io::empty(),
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
        execute_service_with_io(
            base_args(ServicePlatformArg::Windows, ServiceSubcommand::Status),
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let st: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(st["installed"], false);
        assert_eq!(st["active"], false);

        // Uninstall dry-run emits schtasks /Delete without calling runner.
        let calls_before = runner.calls.borrow().len();
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                dry_run: true,
                ..base_args(ServicePlatformArg::Windows, ServiceSubcommand::Uninstall)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        assert_eq!(runner.calls.borrow().len(), calls_before);
        let uninst: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(uninst["commands"][0]["program"], "schtasks");
        assert_eq!(uninst["commands"][0]["args"][0], "/Delete");
    }

    #[test]
    fn systemd_web_and_both_targets_generate_ordered_units_and_lifecycle() {
        let tmp = TempDir::new().unwrap();
        let ctx = test_ctx(&tmp);
        let runner = MockRunner::ok_all();

        // Web-only print uses `<name>-web` and does not reference `<name>.service`.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Web),
                port: 4199,
                name: "mono".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Print)
            },
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let web_unit = String::from_utf8(out).unwrap();
        assert!(web_unit.contains("Description=MonoHarness WebUI (mono-web)"));
        assert!(
            web_unit.contains("ExecStart=/usr/local/bin/monoharness web --no-open --port 4199")
        );
        assert!(!web_unit.contains("After=mono.service"));

        // `both` print emits backend and web units with `After=<name>.service`.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Both),
                port: 3847,
                name: "mono".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Print)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let printed: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(printed["target"], "both");
        let services = printed["services"].as_array().unwrap();
        assert_eq!(services.len(), 2);
        assert_eq!(services[0]["role"], "backend");
        assert_eq!(services[0]["name"], "mono");
        assert!(
            services[0]["content"]
                .as_str()
                .unwrap()
                .contains("ExecStart=/usr/local/bin/monoharness serve --allow-empty")
        );
        assert_eq!(services[1]["role"], "web");
        assert_eq!(services[1]["name"], "mono-web");
        let web_content = services[1]["content"].as_str().unwrap();
        assert!(web_content.contains("After=mono.service"));
        assert!(
            web_content.contains("ExecStart=/usr/local/bin/monoharness web --no-open --port 3847")
        );

        // `both` install writes both units and enables backend before web.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Both),
                port: 3847,
                name: "mono".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Install)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let backend_path = tmp.path().join("cfg/systemd/user/mono.service");
        let web_path = tmp.path().join("cfg/systemd/user/mono-web.service");
        assert!(backend_path.exists());
        assert!(web_path.exists());
        let calls = runner.calls.borrow();
        let enable_units: Vec<&str> = calls
            .iter()
            .filter(|c| c.args.get(1).map(String::as_str) == Some("enable"))
            .map(|c| c.args[3].as_str())
            .collect();
        assert_eq!(enable_units, vec!["mono.service", "mono-web.service"]);
        drop(calls);

        // `both` status reports both units.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Both),
                name: "mono".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Status)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let st: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(st["target"], "both");
        assert_eq!(st["services"][0]["name"], "mono");
        assert_eq!(st["services"][0]["installed"], true);
        assert_eq!(st["services"][1]["name"], "mono-web");
        assert_eq!(st["services"][1]["installed"], true);

        // `both` uninstall disables web before backend and removes both files.
        runner.calls.borrow_mut().clear();
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Both),
                name: "mono".to_owned(),
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Uninstall)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        assert!(!backend_path.exists());
        assert!(!web_path.exists());
        let calls = runner.calls.borrow();
        let disable_units: Vec<&str> = calls
            .iter()
            .filter(|c| c.args.get(1).map(String::as_str) == Some("disable"))
            .map(|c| c.args[3].as_str())
            .collect();
        assert_eq!(disable_units, vec!["mono-web.service", "mono.service"]);
    }

    #[test]
    fn openrc_web_and_both_targets_set_need_dependency_and_order() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_ctx(&tmp);
        ctx.is_root = true;
        let runner = MockRunner::ok_all();

        // Web-only script does NOT add `need monoharness`.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Web),
                port: 3900,
                ..base_args(ServicePlatformArg::Openrc, ServiceSubcommand::Print)
            },
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let web_only = String::from_utf8(out).unwrap();
        assert!(web_only.contains("command_args=\"web --no-open --port 3900\""));
        assert!(web_only.contains("need net"));
        assert!(!web_only.contains("need monoharness"));

        // `both` install writes both scripts with `need monoharness` on `<name>-web`.
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Both),
                port: 3847,
                ..base_args(ServicePlatformArg::Openrc, ServiceSubcommand::Install)
            },
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let backend_script = fs::read_to_string(tmp.path().join("etc-init-d/monoharness")).unwrap();
        let web_script = fs::read_to_string(tmp.path().join("etc-init-d/monoharness-web")).unwrap();
        assert!(backend_script.contains("command_args=\"serve --allow-empty\""));
        assert!(web_script.contains("command_args=\"web --no-open --port 3847\""));
        assert!(web_script.contains("\tneed net\n\tneed monoharness\n"));

        let calls = runner.calls.borrow();
        let started: Vec<&str> = calls
            .iter()
            .filter(|c| c.program == "rc-service")
            .map(|c| c.args[0].as_str())
            .collect();
        assert_eq!(started, vec!["monoharness", "monoharness-web"]);
        drop(calls);

        // `both` uninstall stops web before backend.
        runner.calls.borrow_mut().clear();
        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Both),
                ..base_args(ServicePlatformArg::Openrc, ServiceSubcommand::Uninstall)
            },
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let calls = runner.calls.borrow();
        let stopped: Vec<&str> = calls
            .iter()
            .filter(|c| c.program == "rc-service")
            .map(|c| c.args[0].as_str())
            .collect();
        assert_eq!(stopped, vec!["monoharness-web", "monoharness"]);
    }

    #[test]
    fn windows_web_and_both_targets_register_separate_tasks() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_ctx(&tmp);
        ctx.is_windows = true;
        ctx.binary_path = PathBuf::from("C:\\Mono\\monoharness.exe");
        let runner = MockRunner::ok_all();

        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Web),
                port: 4444,
                ..base_args(ServicePlatformArg::Windows, ServiceSubcommand::Print)
            },
            false,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let web_ps = String::from_utf8(out).unwrap();
        assert!(web_ps.contains("Register-ScheduledTask -TaskName 'monoharness-web'"));
        assert!(web_ps.contains("'web --no-open --port 4444'"));

        let mut out = Vec::new();
        execute_service_with_io(
            ServiceArgs {
                target: Some(ServiceTargetArg::Both),
                port: 3847,
                ..base_args(ServicePlatformArg::Windows, ServiceSubcommand::Install)
            },
            true,
            &ctx,
            &runner,
            &mut io::empty(),
            &mut out,
        )
        .unwrap();
        let calls = runner.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].args[3], "monoharness");
        assert!(calls[0].args[7].contains("serve --allow-empty"));
        assert_eq!(calls[1].args[3], "monoharness-web");
        assert!(calls[1].args[7].contains("web --no-open --port 3847"));

        let payload: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(payload["target"], "both");
        assert_eq!(payload["services"][0]["name"], "monoharness");
        assert_eq!(payload["services"][1]["name"], "monoharness-web");
    }

    #[test]
    fn interactive_install_prompts_when_target_omitted_and_defaults_otherwise() {
        let tmp = TempDir::new().unwrap();
        let mut ctx = test_ctx(&tmp);
        ctx.is_interactive = true;

        // Choice "2" installs both backend and web.
        let runner = MockRunner::ok_all();
        let mut out = Vec::new();
        let mut input = io::Cursor::new(b"2\n");
        execute_service_with_io(
            base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Install),
            false,
            &ctx,
            &runner,
            &mut input,
            &mut out,
        )
        .unwrap();
        let output_text = String::from_utf8(out).unwrap();
        assert!(output_text.contains("1. Backend only (recommended — 24/7 Gateway + plugins)"));
        assert!(output_text.contains("2. Backend + WebUI (24/7 Gateway + persistent WebUI)"));
        assert!(output_text.contains("3. WebUI only (persistent WebUI service)"));
        assert!(
            tmp.path()
                .join("cfg/systemd/user/monoharness.service")
                .exists()
        );
        assert!(
            tmp.path()
                .join("cfg/systemd/user/monoharness-web.service")
                .exists()
        );

        // Choice "3" installs web-only.
        let tmp3 = TempDir::new().unwrap();
        let mut ctx3 = test_ctx(&tmp3);
        ctx3.is_interactive = true;
        let mut out3 = Vec::new();
        let mut input3 = io::Cursor::new(b"bad\n3\n");
        execute_service_with_io(
            base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Install),
            false,
            &ctx3,
            &runner,
            &mut input3,
            &mut out3,
        )
        .unwrap();
        let text3 = String::from_utf8(out3).unwrap();
        assert!(text3.contains("Invalid selection 'bad'"));
        assert!(
            !tmp3
                .path()
                .join("cfg/systemd/user/monoharness.service")
                .exists()
        );
        assert!(
            tmp3.path()
                .join("cfg/systemd/user/monoharness-web.service")
                .exists()
        );

        // Empty input defaults to backend only.
        let tmp1 = TempDir::new().unwrap();
        let mut ctx1 = test_ctx(&tmp1);
        ctx1.is_interactive = true;
        let mut out1 = Vec::new();
        let mut input1 = io::Cursor::new(b"\n");
        execute_service_with_io(
            base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Install),
            false,
            &ctx1,
            &runner,
            &mut input1,
            &mut out1,
        )
        .unwrap();
        assert!(
            tmp1.path()
                .join("cfg/systemd/user/monoharness.service")
                .exists()
        );
        assert!(
            !tmp1
                .path()
                .join("cfg/systemd/user/monoharness-web.service")
                .exists()
        );

        // Even when interactive, `--json` or `--dry-run` skips prompting and defaults to backend.
        let tmp_dry = TempDir::new().unwrap();
        let mut ctx_dry = test_ctx(&tmp_dry);
        ctx_dry.is_interactive = true;
        let mut out_dry = Vec::new();
        let mut input_empty = io::Cursor::new(b"");
        execute_service_with_io(
            ServiceArgs {
                dry_run: true,
                ..base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Install)
            },
            false,
            &ctx_dry,
            &runner,
            &mut input_empty,
            &mut out_dry,
        )
        .unwrap();
        let dry_text = String::from_utf8(out_dry).unwrap();
        assert!(!dry_text.contains("Select [1-3]"));
        assert!(dry_text.contains("role=backend"));

        let mut out_json = Vec::new();
        let mut input_empty2 = io::Cursor::new(b"");
        execute_service_with_io(
            base_args(ServicePlatformArg::Systemd, ServiceSubcommand::Install),
            true,
            &ctx_dry,
            &runner,
            &mut input_empty2,
            &mut out_json,
        )
        .unwrap();
        let json_payload: serde_json::Value = serde_json::from_slice(&out_json).unwrap();
        assert_eq!(json_payload["target"], "backend");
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
            "--target",
            "both",
            "--port",
            "4200",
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
        assert_eq!(s1.target, Some(ServiceTargetArg::Both));
        assert_eq!(s1.port, 4200);
        assert!(s1.dry_run);
        assert_eq!(s1.name, "mono-dev");
        assert!(matches!(s1.action, ServiceSubcommand::Install));

        let cli2 = crate::Cli::try_parse_from([
            "monoharness",
            "service",
            "--platform",
            "openrc",
            "--target",
            "web",
            "--dry-run",
            "print",
        ])
        .unwrap();
        let Some(crate::Commands::Service(s2)) = cli2.command else {
            panic!("expected Service");
        };
        assert_eq!(s2.platform, ServicePlatformArg::Openrc);
        assert_eq!(s2.target, Some(ServiceTargetArg::Web));
        assert_eq!(s2.port, 3847);
        assert!(s2.dry_run);
        assert_eq!(s2.name, "monoharness");
        assert!(matches!(s2.action, ServiceSubcommand::Print));
    }
}
