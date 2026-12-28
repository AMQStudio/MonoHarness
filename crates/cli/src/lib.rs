//! `monoharness` CLI library: `web`, `serve`, `log`, `replay`, `approvals`, `link`, `conformance`,
//! `inspector`, `plugin`, `pair`, `secret`, `update`, `service`, `embed-server` and `export-learning`.
//! May call every workspace crate except `lab`. Invariant: no workspace crate depends on it.

#![forbid(unsafe_code)]

pub mod commands;
mod common;

use std::io::{ErrorKind, IsTerminal, Write};
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use monoharness_conformance::ConformanceLevel;

pub use commands::approvals::canonical_h_act_details;
pub use commands::serve::{ServeBodyReport, ServeStartupReport, run_serve_with_provider};

/// Top-level `monoharness` CLI arguments.
#[derive(Debug, Parser)]
#[command(
    name = "monoharness",
    version = commands::update::CURRENT_VERSION,
    about = "MonoHarness CLI"
)]
pub struct Cli {
    /// Override path to `monoharness.toml`.
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Emit strictly machine-readable JSON on stdout.
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Serve the localhost WebUI (also the default when running bare `monoharness` in a TTY).
    Web(WebArgs),
    /// Run a long-lived Gateway daemon connected to configured plugins (`[plugins.<id>]` / `[[bodies]]`).
    Serve(ServeArgs),
    /// Query event logs or explain a single gate decision (`--explain <id>`).
    Log(LogArgs),
    /// Replay a recorded log offline with zero model calls and verify bit-identical decisions.
    Replay(ReplayArgs),
    /// Inspect pending approvals (with canonical `H_act`) or attempt resolution.
    Approvals(ApprovalsArgs),
    /// Manage canonical `κ(b, a)` cross-body identity links and bilateral challenges.
    Link(LinkArgs),
    /// Run black-box Waist-1/Waist-2 conformance suites (`monoharness-conformance`).
    Conformance(ConformanceArgs),
    /// Inspect `traceparent` traces and active Cedar Valve policy rules/toggles.
    Inspector(InspectorArgs),
    /// Deterministically replay state offline and export learned tables to canonical Markdown.
    ExportLearning(ExportLearningArgs),
    /// Manage plugins in `monoharness.toml` (`list`, `install`, `enable`, `disable`, `remove`).
    Plugin(PluginArgs),
    /// Run interactive pairing for a plugin (e.g. `mono pair whatsapp`).
    Pair(PairArgs),
    /// Manage secrets in `secrets.toml` (`list`, `set`, `unset`) without printing secret values.
    Secret(SecretArgs),
    /// Validate a `models.toml` model registry and its committed `models.lock`.
    Registry(RegistryArgs),
    /// Check for or install the latest MonoHarness release (`mono update`).
    Update(UpdateArgs),
    /// Manage background OS service definitions (`install`, `uninstall`, `status`, `print`).
    Service(ServiceArgs),
    /// Manage isolated souls (`list`, `get`, `create`, `update`, `delete`, `grant`, `revoke`).
    Souls(SoulsArgs),
    /// Manage cross-soul delegations (`list`, `get`, `submit`, `cancel`).
    Delegations(DelegationsArgs),
    /// Inspect, record, or forget shared user memory facts (`list`, `record`, `forget`).
    UserMemory(UserMemoryArgs),
    /// Hold the memory model (EmbeddingGemma 2) once for several installations on this computer.
    EmbedServer(EmbedServerArgs),
    /// Internal entrypoint for a plugin that an assistant wrote.
    #[command(hide = true, name = "__builtin-script")]
    BuiltinScript {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Internal stdio entrypoint for the built-in workspace extension.
    #[command(hide = true, name = "__builtin-workspace")]
    BuiltinWorkspace {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Debug, Default, Args)]
pub struct UpdateArgs {
    /// Only check whether a newer release is available without installing.
    #[arg(long)]
    pub check: bool,
    /// Install a specific release tag (e.g. `v0.1.0`).
    #[arg(long)]
    pub version: Option<String>,
    /// Build directly from GitHub `main` using Cargo instead of downloading a prebuilt release.
    #[arg(long)]
    pub from_source: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum ServicePlatformArg {
    #[default]
    Auto,
    Systemd,
    Openrc,
    Windows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ServiceTargetArg {
    /// 24/7 Gateway daemon (`monoharness serve --allow-empty`).
    Backend,
    /// Persistent WebUI service (`monoharness web --no-open --port <port>`).
    Web,
    /// Both the 24/7 Gateway daemon and the persistent WebUI service.
    Both,
}

#[derive(Debug, Args)]
pub struct ServiceArgs {
    /// Target service manager (`auto`, `systemd`, `openrc`, or `windows`).
    #[arg(long, value_enum, global = true, default_value_t = ServicePlatformArg::Auto)]
    pub platform: ServicePlatformArg,
    /// Service target (`backend`, `web`, or `both`); prompts interactively on `install` if omitted in a TTY.
    #[arg(long, value_enum, global = true)]
    pub target: Option<ServiceTargetArg>,
    /// Loopback port for the WebUI service when target is `web` or `both`.
    #[arg(long, global = true, default_value_t = 3847)]
    pub port: u16,
    /// Print planned files and commands without writing files or invoking service tools.
    #[arg(long, global = true)]
    pub dry_run: bool,
    /// Service / task name (default `monoharness`).
    #[arg(long, global = true, default_value = "monoharness")]
    pub name: String,
    #[command(subcommand)]
    pub action: ServiceSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum ServiceSubcommand {
    /// Generate, write, and enable/start the OS background service.
    Install,
    /// Stop, disable, and remove the OS background service.
    Uninstall,
    /// Query whether the OS background service is installed and active.
    Status,
    /// Print the generated service definition to stdout with zero side effects.
    Print,
}

#[derive(Debug, Default, Args)]
pub struct ServeArgs {
    /// Optional data/store directory override for this daemon.
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// Connect only the specified `[plugins.<id>]` / `[[bodies]]` config id(s); repeatable.
    #[arg(long = "plugin", alias = "body")]
    pub bodies: Vec<String>,
    /// Allow starting the daemon with zero configured or selected plugins/`[[bodies]]`.
    #[arg(long)]
    pub allow_empty: bool,
    /// Optional bounded runtime duration in milliseconds before graceful shutdown.
    #[arg(long)]
    pub exit_after_ms: Option<u64>,
}

#[derive(Debug, Args)]
pub struct EmbedServerArgs {
    /// Loopback port to answer on.
    #[arg(long, default_value_t = 3850)]
    pub port: u16,
    /// Folder of the model files (default: the cache folder of this user).
    #[arg(long)]
    pub folder: Option<PathBuf>,
}

#[derive(Debug, Default, Args)]
pub struct WebArgs {
    /// Loopback port to bind (default 0 = OS-chosen ephemeral port; busy ports fall back to ephemeral).
    #[arg(long, default_value_t = 0)]
    pub port: u16,
    /// Do not open the default browser (also skipped under SSH).
    #[arg(long)]
    pub no_open: bool,
    /// Optional data/store directory override for this session.
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// Frontend dev-server base URL for asset proxying (e.g. http://127.0.0.1:5173).
    #[arg(long)]
    pub dev_proxy: Option<String>,
}

#[derive(Debug, Args)]
pub struct LogArgs {
    /// Filter events by place id.
    #[arg(long)]
    pub place: Option<String>,
    /// Filter events by source/actor id.
    #[arg(long)]
    pub source: Option<String>,
    /// Filter events by canonical EventKind snake_case name (e.g. decision, percept, door_verdict).
    #[arg(long)]
    pub kind: Option<String>,
    /// Filter events with timestamp_ms >= since.
    #[arg(long)]
    pub since: Option<u64>,
    /// Filter events with timestamp_ms <= until.
    #[arg(long)]
    pub until: Option<u64>,
    /// Explain a single decision event (or decision targeting event id).
    #[arg(long)]
    pub explain: Option<u64>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum ReplayModeArg {
    #[value(alias = "two-epoch")]
    Pinned,
    #[value(alias = "full")]
    Unpinned,
}

#[derive(Debug, Args)]
pub struct ReplayArgs {
    /// Override PRNG seed (defaults to `soul.seed` in config, or 1).
    #[arg(long)]
    pub seed: Option<u64>,
    /// Replay mode (`pinned` or `unpinned`; legacy aliases `two-epoch` and `full` accepted).
    #[arg(long, value_enum, default_value_t = ReplayModeArg::Pinned)]
    pub mode: ReplayModeArg,
    /// Optional JSON file containing an array of EventRecord values to replay offline.
    #[arg(long)]
    pub log_json: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ApprovalsArgs {
    #[command(subcommand)]
    pub action: Option<ApprovalsSubcommand>,
}

#[derive(Debug, Subcommand)]
pub enum ApprovalsSubcommand {
    /// List pending `Held` actions with canonical `H_act` and canonical JSON preimage.
    List,
    /// Attempt to grant a pending approval by `action_id`.
    Grant { action_id: String },
    /// Attempt to deny a pending approval by `action_id`.
    Deny { action_id: String },
}

#[derive(Debug, Args)]
pub struct LinkArgs {
    #[command(subcommand)]
    pub action: LinkSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum LinkSubcommand {
    /// List configured `[[person]]` accounts and active prospective `actor_linked` links.
    List,
    /// Resolve `(body_id, account_id)` via `[[person]] -> E_link -> κ(b, a)`.
    Resolve {
        #[arg(long)]
        body: String,
        #[arg(long)]
        account: String,
    },
    /// Initiate a dual-nonce bilateral challenge (`actor_link_challenge`).
    Initiate {
        #[arg(long)]
        primary_body: String,
        #[arg(long)]
        primary_account: String,
        #[arg(long)]
        secondary_body: String,
        #[arg(long)]
        secondary_account: String,
        /// Include generated nonces in output for out-of-band delivery/testing.
        #[arg(long)]
        emit_nonces: bool,
    },
    /// Verify a bilateral challenge (`actor_linked`).
    Verify {
        #[arg(long)]
        challenge: String,
        #[arg(long)]
        nonce1: String,
        #[arg(long)]
        nonce2: String,
        #[arg(long)]
        owner_confirmed: bool,
    },
    /// Revoke an active link (`actor_unlinked`).
    Unlink {
        #[arg(long)]
        body: String,
        #[arg(long)]
        account: String,
        #[arg(long, default_value = "owner_unlinked")]
        reason: String,
    },
}

#[derive(Debug, Args)]
pub struct ConformanceArgs {
    #[command(subcommand)]
    pub target: ConformanceSubcommand,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum LevelArg {
    Must,
    Should,
    May,
}

impl From<LevelArg> for ConformanceLevel {
    fn from(value: LevelArg) -> Self {
        match value {
            LevelArg::Must => Self::Must,
            LevelArg::Should => Self::Should,
            LevelArg::May => Self::May,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum ConformanceSubcommand {
    /// Run Body TCK (`B-MUST-01..07`, etc.) against a body binary.
    Body {
        #[arg(long)]
        target: String,
        #[arg(long = "target-arg")]
        target_args: Vec<String>,
        #[arg(long, value_enum, default_value_t = LevelArg::Must)]
        level: LevelArg,
        #[arg(long)]
        json_report: Option<PathBuf>,
    },
    /// Run Core TCK (`C-MUST-01..04`, etc.) against a Core harness binary.
    Core {
        #[arg(long)]
        target: String,
        #[arg(long = "target-arg")]
        target_args: Vec<String>,
        #[arg(long, value_enum, default_value_t = LevelArg::Must)]
        level: LevelArg,
        #[arg(long)]
        json_report: Option<PathBuf>,
    },
}

#[derive(Debug, Args)]
pub struct InspectorArgs {
    /// Optional `traceparent` filter when inspecting trace records.
    #[arg(long)]
    pub traceparent: Option<String>,
}

#[derive(Debug, Args)]
pub struct ExportLearningArgs {
    /// Output Markdown file path.
    #[arg(long)]
    pub out: PathBuf,
    /// Optional data/store directory override.
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// Optional JSON file containing an array of EventRecord values to replay offline.
    #[arg(long)]
    pub log_json: Option<PathBuf>,
    /// Optional place ID filter.
    #[arg(long)]
    pub place: Option<String>,
    /// Include private-audience (e.g. DM) learned items (excluded by default).
    #[arg(long)]
    pub include_private: bool,
}

#[derive(Debug, Args)]
pub struct PluginArgs {
    #[command(subcommand)]
    pub action: PluginSubcommand,
}

#[derive(Debug, Args)]
pub struct PluginInstallArgs {
    /// Plugin id(s) or GitHub repo (`owner/repo`, `github:owner/repo`, `https://github.com/owner/repo`).
    #[arg(required_unless_present = "repo")]
    pub names: Vec<String>,
    /// Custom command or binary path (for third-party plugins or overriding a built-in).
    #[arg(long)]
    pub command: Option<String>,
    /// Plugin kind (`adapter` or `capability`).
    #[arg(long)]
    pub kind: Option<String>,
    /// Extra command arguments (repeatable).
    #[arg(long = "arg")]
    pub args: Vec<String>,
    /// Required dependencies (repeatable).
    #[arg(long = "dep")]
    pub deps: Vec<String>,
    /// Optional dependencies (repeatable).
    #[arg(long = "opt-dep")]
    pub opt_deps: Vec<String>,
    /// Unix domain socket path for `unix_socket` transport.
    #[arg(long)]
    pub socket: Option<PathBuf>,
    /// Release tag to download (e.g. `v0.1.0`; defaults to latest).
    #[arg(long)]
    pub version: Option<String>,
    /// Configure a local plugin in `monoharness.toml` without downloading from GitHub Releases.
    #[arg(long)]
    pub no_download: bool,
    /// GitHub repository for third-party or explicit release installs (`owner/repo`, `github:owner/repo`, `https://github.com/owner/repo`).
    #[arg(long)]
    pub repo: Option<String>,
    /// Override `[plugins.<id>]` id when installing from `--repo` or a GitHub target.
    #[arg(long)]
    pub id: Option<String>,
    /// Override binary executable name inside the release archive or built crate.
    #[arg(long)]
    pub bin: Option<String>,
    /// Allow third-party GitHub release install if `SHA256SUMS.txt` is missing (mismatches still fail closed).
    #[arg(long)]
    pub allow_unverified: bool,
}

#[derive(Debug, Subcommand)]
pub enum PluginSubcommand {
    /// List configured plugins in `monoharness.toml` and discovered built-in plugins.
    List,
    /// Show the versioned official plugin catalog (read-only; no downloads or installs).
    Catalog {
        /// Locale for public copy (for example `id` or `en`); catalog default otherwise.
        #[arg(long)]
        locale: Option<String>,
        /// Official catalog entry id (omit to list all entries).
        id: Option<String>,
    },
    /// Install one or more built-in, online GitHub Release, or custom plugins into `monoharness.toml`.
    Install(Box<PluginInstallArgs>),
    /// Enable a configured `[plugins.<id>]` entry in `monoharness.toml`.
    Enable { id: String },
    /// Disable a configured `[plugins.<id>]` entry in `monoharness.toml`.
    Disable { id: String },
    /// Remove a configured `[plugins.<id>]` entry from `monoharness.toml`.
    Remove { id: String },
}

#[derive(Debug, Args)]
pub struct PairArgs {
    /// Plugin id to pair (e.g. `whatsapp`).
    pub plugin: String,
    /// Phone number for phone-number pairing code flow instead of QR code.
    #[arg(long)]
    pub phone: Option<String>,
    /// Override session database path (defaults to `<data_dir>/plugins/<id>/session.db`).
    #[arg(long)]
    pub db: Option<PathBuf>,
    /// Extra trailing arguments forwarded to the plugin binary.
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub extra_args: Vec<String>,
}

#[derive(Debug, Args)]
pub struct RegistryArgs {
    #[command(subcommand)]
    pub action: RegistrySubcommand,
}

#[derive(Debug, Subcommand)]
pub enum RegistrySubcommand {
    /// Validate the registry and fail when an alias identity differs from `models.lock`
    /// (the `registry-lock-check` CI gate).
    Check {
        /// Path to `models.toml` (the lock is the sibling `models.lock`).
        path: PathBuf,
        /// Append aliases missing from the lock; existing fingerprints are never rewritten.
        #[arg(long)]
        write_lock: bool,
    },
}

#[derive(Debug, Args)]
pub struct SecretArgs {
    #[command(subcommand)]
    pub action: SecretSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum SecretSubcommand {
    /// List configured secret key names (NEVER prints secret values).
    List,
    /// Set a secret key in `secrets.toml` (top-level or `[env]` with `--env`).
    Set {
        /// Secret key name (e.g. `embed_api_key` or `TELEGRAM_BOT_TOKEN`).
        key: String,
        /// Secret value provided inline.
        #[arg(long, conflicts_with_all = ["from_env", "stdin"])]
        value: Option<String>,
        /// Read secret value from the named environment variable.
        #[arg(long, conflicts_with_all = ["value", "stdin"])]
        from_env: Option<String>,
        /// Read secret value from stdin (single trimmed line).
        #[arg(long, conflicts_with_all = ["value", "from_env"])]
        stdin: bool,
        /// Store under `[env].<key>` (forwarded to spawned plugins) instead of top-level.
        #[arg(long)]
        env: bool,
    },
    /// Remove a secret key from `secrets.toml`.
    Unset {
        /// Secret key name to remove.
        key: String,
        /// Remove from `[env].<key>` instead of top-level.
        #[arg(long)]
        env: bool,
    },
}

#[derive(Debug, Args)]
pub struct SoulsArgs {
    #[command(subcommand)]
    pub action: SoulsSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum SoulsSubcommand {
    /// List registered souls (`default` first).
    List,
    /// Show one soul's record, redacted config, and epoch.
    Get { soul_id: String },
    /// Create a new isolated soul.
    Create {
        /// Optional explicit `soul_id` (defaults to slugified display name).
        #[arg(long)]
        soul_id: Option<String>,
        /// Human-readable display name.
        #[arg(long)]
        display_name: Option<String>,
        /// Pin a per-soul model alias.
        #[arg(long)]
        model: Option<String>,
        /// Override notice/response language (`en` or `id`).
        #[arg(long)]
        language: Option<String>,
        /// Override IANA timezone (e.g. `Asia/Jakarta`).
        #[arg(long)]
        timezone: Option<String>,
        /// Raw JSON `config_patch` object merged with flag overrides.
        #[arg(long)]
        config_json: Option<String>,
        /// Explicit idempotency key.
        #[arg(long)]
        idempotency_key: Option<String>,
        /// Optional capability grant ID when delegated.
        #[arg(long)]
        grant_id: Option<String>,
        /// Optional approval ID if bound.
        #[arg(long)]
        approval_id: Option<String>,
    },
    /// Update a soul's display name or redacted config (epoch-checked).
    Update {
        soul_id: String,
        /// Expected optimistic-concurrency epoch (auto-resolved if omitted).
        #[arg(long)]
        expected_epoch: Option<u64>,
        #[arg(long)]
        display_name: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        language: Option<String>,
        #[arg(long)]
        timezone: Option<String>,
        #[arg(long)]
        config_json: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long)]
        grant_id: Option<String>,
        #[arg(long)]
        approval_id: Option<String>,
    },
    /// Tombstone (delete) a non-default soul.
    Delete {
        soul_id: String,
        #[arg(long)]
        expected_epoch: Option<u64>,
        #[arg(long)]
        grant_id: Option<String>,
        #[arg(long)]
        approval_id: Option<String>,
    },
    /// Issue a bounded capability grant to a bot soul.
    Grant {
        #[arg(long)]
        bot_soul_id: String,
        /// Comma-separated or repeated capability names (e.g. `souls.create,delegations.submit`).
        #[arg(long = "ops", required = true)]
        ops: Vec<String>,
        #[arg(long, default_value_t = 6)]
        max_creates: u32,
        #[arg(long, default_value_t = 6)]
        rate_per_hour: u32,
        #[arg(long, default_value_t = 1)]
        expires_hours: u64,
    },
    /// Revoke an active grant by `grant_id`.
    Revoke { grant_id: String },
    /// List active and revoked grants.
    Grants,
}

#[derive(Debug, Args)]
pub struct DelegationsArgs {
    #[command(subcommand)]
    pub action: DelegationsSubcommand,
}

#[derive(Debug, Subcommand)]
pub enum DelegationsSubcommand {
    /// List delegation tasks (optionally filtered by `soul_id`).
    List {
        #[arg(long)]
        soul_id: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: u64,
    },
    /// Show details of a delegation task by `task_id`.
    Get { task_id: String },
    /// Submit a cross-soul delegation task.
    Submit {
        #[arg(long, default_value = "soul")]
        sender: String,
        #[arg(long)]
        target: String,
        #[arg(long)]
        text: String,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long)]
        grant_id: Option<String>,
        #[arg(long)]
        approval_id: Option<String>,
        #[arg(long)]
        reply_to: Option<String>,
    },
    /// Cancel a queued/running delegation task by `task_id`.
    Cancel { task_id: String },
}

#[derive(Debug, Args)]
pub struct UserMemoryArgs {
    #[command(subcommand)]
    pub action: UserMemorySubcommand,
}

#[derive(Debug, Subcommand)]
pub enum UserMemorySubcommand {
    /// List shared user memory facts (optionally filtered by `person_id` and categories).
    List {
        #[arg(long)]
        person_id: Option<String>,
        #[arg(long = "category")]
        categories: Vec<String>,
    },
    /// Record one shared user fact with provenance.
    Record {
        #[arg(long)]
        person_id: String,
        #[arg(long, default_value = "fact")]
        category: String,
        #[arg(long)]
        key: Option<String>,
        #[arg(long)]
        text: String,
        #[arg(long, default_value = "soul")]
        origin_soul_id: String,
    },
    /// Hard-forget all events and shared user facts for `person_id` across all soul stores.
    Forget {
        person_id: String,
        #[arg(long, default_value = "cli:user_memory_forget")]
        reason: String,
    },
}

/// Result returned by [`execute_cli`] indicating exit status (0 = success, non-zero = error).
/// Runs the built-in workspace extension over stdio without holding a global stdout lock.
pub fn run_builtin_workspace(args: &[String]) {
    monoharness_workspace::stdio::run_stdio(args);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliOutcome {
    pub exit_code: u8,
}

/// Notes when nobody reads the output any more, as after `| head -1`.
struct Output<'a> {
    inner: &'a mut dyn Write,
    is_closed: bool,
}

impl Output<'_> {
    fn note<T>(&mut self, written: std::io::Result<T>) -> std::io::Result<T> {
        self.is_closed |= matches!(&written, Err(err) if err.kind() == ErrorKind::BrokenPipe);
        written
    }
}

impl Write for Output<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buf);
        self.note(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let written = self.inner.flush();
        self.note(written)
    }
}

/// Runs the parsed [`Cli`] command, writing stdout to `out` and errors/cues to `err`.
pub fn execute_cli(cli: Cli, out: &mut dyn Write, err: &mut dyn Write) -> CliOutcome {
    let out = &mut Output {
        inner: out,
        is_closed: false,
    };
    let config_opt = cli.config.as_deref();
    let json_mode = cli.json;

    let res = match cli.command {
        None => {
            if json_mode || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                Err("interactive WebUI requires a TTY (without --json); pass a subcommand such as 'monoharness serve' or 'monoharness web', or 'monoharness --help'".to_owned())
            } else {
                commands::web::cmd_web(config_opt, WebArgs::default(), out, err)
            }
        }
        Some(Commands::Web(args)) => {
            if json_mode {
                Err("--json is not supported with interactive WebUI".to_owned())
            } else {
                commands::web::cmd_web(config_opt, args, out, err)
            }
        }
        Some(Commands::Serve(args)) => {
            commands::serve::cmd_serve(config_opt, json_mode, args, out, err)
        }
        Some(Commands::Log(args)) => commands::inspect::cmd_log(config_opt, json_mode, args, out),
        Some(Commands::Replay(args)) => {
            commands::inspect::cmd_replay(config_opt, json_mode, args, out, err)
        }
        Some(Commands::Approvals(args)) => {
            commands::approvals::cmd_approvals(config_opt, json_mode, args, out)
        }
        Some(Commands::Link(args)) => commands::link::cmd_link(config_opt, json_mode, args, out),
        Some(Commands::Conformance(args)) => commands::inspect::cmd_conformance(args, out),
        Some(Commands::Inspector(args)) => {
            commands::inspect::cmd_inspector(config_opt, json_mode, args, out)
        }
        Some(Commands::ExportLearning(args)) => {
            commands::export_learning::cmd_export_learning(config_opt, json_mode, args, out)
        }
        Some(Commands::Plugin(args)) => {
            commands::plugin::cmd_plugin(config_opt, json_mode, args, out, err)
        }
        Some(Commands::Pair(args)) => commands::plugin::cmd_pair(config_opt, args),
        Some(Commands::Secret(args)) => {
            commands::secret::cmd_secret(config_opt, json_mode, args, out)
        }
        Some(Commands::Registry(args)) => commands::registry::cmd_registry(json_mode, args, out),
        Some(Commands::Update(args)) => commands::update::cmd_update(json_mode, args, out, err),
        Some(Commands::Service(args)) => {
            commands::service::cmd_service(config_opt, json_mode, args, out)
        }
        Some(Commands::Souls(args)) => commands::souls::cmd_souls(config_opt, json_mode, args, out),
        Some(Commands::Delegations(args)) => {
            commands::souls::cmd_delegations(config_opt, json_mode, args, out)
        }
        Some(Commands::UserMemory(args)) => {
            commands::souls::cmd_user_memory(config_opt, json_mode, args, out)
        }
        Some(Commands::EmbedServer(args)) => commands::embed_server::cmd_embed_server(args, out),
        Some(Commands::BuiltinScript { args }) => Ok(monoharness_script::run(&args)),
        Some(Commands::BuiltinWorkspace { args }) => {
            monoharness_workspace::stdio::run_stdio(&args);
            Ok(0)
        }
    };

    match res {
        Ok(code) => CliOutcome { exit_code: code },
        // Whoever read it has what they wanted.
        Err(_) if out.is_closed => CliOutcome { exit_code: 0 },
        Err(msg) => {
            let _ = writeln!(err, "error: {msg}");
            CliOutcome { exit_code: 1 }
        }
    }
}
