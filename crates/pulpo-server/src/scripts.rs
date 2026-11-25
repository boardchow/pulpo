use std::fs::File;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use crate::paths;

pub fn log_path(kind: &str, project: &str) -> PathBuf {
    paths::state_dir().join("logs").join(format!("{kind}-{project}.log"))
}

/// In its own process group, so it outlives the server.
pub fn run(script: &str, dir: &Path, env: &[(String, String)], log: &Path) -> io::Result<Child> {
    let out = File::options().create(true).append(true).open(log)?;
    Command::new("sh")
        .args(["-c", script])
        .current_dir(dir)
        .envs(env.iter().cloned())
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .process_group(0)
        .spawn()
}
