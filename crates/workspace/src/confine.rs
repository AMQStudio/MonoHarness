//! Commands of an assistant run confined where the computer can do it (Linux with `bwrap`): they
//! see the system read-only, write only in the folder they work in, and have no network unless it
//! is asked for. Credentials and the data of MonoHarness are out of sight.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use crate::config::EnvironmentMode;

/// What one command may reach.
#[derive(Debug, Clone)]
pub(crate) struct Confinement {
    /// The folder it works in and its `HOME`.
    pub(crate) writable: Vec<PathBuf>,
    /// The folder it sees as `/tmp`.
    pub(crate) tmp: PathBuf,
    pub(crate) hidden: Vec<PathBuf>,
    /// Network, and writing in `.git`: what cannot be undone.
    pub(crate) online: bool,
}

const ALWAYS: &[&str] = &[
    "--die-with-parent",
    "--unshare-pid",
    "--unshare-ipc",
    "--ro-bind",
    "/",
    "/",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    // Sockets of the desktop, of containers and of the system live here.
    "--tmpfs",
    "/run",
];

/// Whether commands can be confined on this computer. Tried once.
pub(crate) fn works(mode: EnvironmentMode) -> bool {
    static WORKS: OnceLock<bool> = OnceLock::new();
    mode == EnvironmentMode::Sandbox
        && *WORKS.get_or_init(|| {
            Command::new("bwrap")
                .args(ALWAYS)
                .args(["--unshare-net", "true"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|status| status.success())
        })
}

/// Folders with credentials in the home of the person who runs MonoHarness.
pub(crate) fn credentials() -> impl Iterator<Item = PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    [
        ".ssh",
        ".gnupg",
        ".aws",
        ".azure",
        ".kube",
        ".docker",
        ".config/gh",
        ".config/gcloud",
        ".password-store",
    ]
    .into_iter()
    .filter_map(move |name| Some(home.as_ref()?.join(name)))
}

impl Confinement {
    /// `sh`, confined. The caller adds `-c` and the command.
    pub(crate) fn shell(&self, cwd: &Path) -> Command {
        let mut mounts: Vec<(&str, &Path)> = Vec::new();
        mounts.extend(self.hidden.iter().map(|path| ("--tmpfs", path.as_path())));
        mounts.extend(self.writable.iter().map(|path| ("--bind", path.as_path())));
        let git: Vec<PathBuf> = self.writable.iter().map(|path| path.join(".git")).collect();
        if !self.online {
            mounts.extend(git.iter().map(|path| ("--ro-bind", path.as_path())));
        }
        mounts.retain(|(_, path)| path.exists());
        // A folder inside another one comes after it, so that the narrower rule counts.
        mounts.sort_by_key(|(_, path)| path.components().count());

        let mut cmd = Command::new("bwrap");
        cmd.args(ALWAYS);
        if self.online {
            let resolver = "/run/systemd/resolve";
            cmd.args(["--ro-bind-try", resolver, resolver]);
        } else {
            cmd.arg("--unshare-net");
        }
        cmd.arg("--bind").arg(&self.tmp).arg("/tmp");
        for (kind, path) in mounts {
            cmd.arg(kind);
            if kind != "--tmpfs" {
                cmd.arg(path);
            }
            cmd.arg(path);
        }
        cmd.arg("--chdir").arg(cwd).arg("sh");
        cmd
    }
}
