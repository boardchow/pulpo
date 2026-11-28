use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::paths;

const MARKER: &str = "_PULPO_DESKTOP_ENV_";
const LEAKED: [&str; 4] = ["COMPOSE_FILE", "COMPOSE_PROJECT_NAME", "COMPOSE_PATH_SEPARATOR", "PORT"];

static LOGIN: OnceLock<Vec<(String, String)>> = OnceLock::new();

pub fn log_path(kind: &str, project: &str) -> PathBuf {
    paths::state_dir().join("logs").join(format!("{kind}-{project}.log"))
}

/// Opened from Finder, the server only has launchd's bare PATH; a terminal has the login shell's.
pub fn capture_login_env() {
    LOGIN.get_or_init(|| {
        let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
        login_env(Path::new(&shell), Duration::from_secs(10)).unwrap_or_else(current_env)
    });
}

#[cfg(test)]
pub(crate) fn use_login_shell(shell: &Path) {
    LOGIN.get_or_init(|| login_env(shell, Duration::from_secs(5)).expect("the stand-in shell prints its environment"));
}

fn current_env() -> Vec<(String, String)> {
    std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect()
}

pub fn path() -> OsString {
    match LOGIN.get().and_then(|env| env.iter().find(|(k, _)| k == "PATH")) {
        Some((_, path)) => path.into(),
        None => std::env::var_os("PATH").unwrap_or_default(),
    }
}

/// By its full path, so the standard library can spawn it without forking the caller's whole heap.
pub fn program(name: &str) -> PathBuf {
    std::env::split_paths(&path())
        .map(|dir| dir.join(name))
        .find(|file| file.metadata().is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0))
        .unwrap_or_else(|| name.into())
}

/// Into a file, not a pipe: a daemon the shell's profile starts can keep a pipe open forever.
fn login_env(shell: &Path, limit: Duration) -> Option<Vec<(String, String)>> {
    let file = std::env::temp_dir().join(format!("pulpo-desktop-env-{}-{:?}", std::process::id(), std::thread::current().id()));
    let mut out = File::options().read(true).write(true).create(true).truncate(true).open(&file).ok()?;
    let _ = fs::remove_file(&file);
    let mut command = Command::new(shell);
    command.args(["-l", "-i", "-c", &format!("printf {MARKER}; /usr/bin/env -0")]);
    command.stdin(Stdio::null()).stdout(out.try_clone().ok()?).stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn().ok()?;
    let end = Instant::now() + limit;
    while child.try_wait().ok()?.is_none() {
        if Instant::now() > end {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut bytes = Vec::new();
    out.rewind().ok()?;
    out.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let (_, env) = text.split_once(MARKER)?;
    let env: Vec<(String, String)> =
        env.split('\0').filter_map(|entry| entry.split_once('=')).filter(|(k, _)| !k.is_empty()).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    env.iter().any(|(k, _)| k == "PATH").then_some(env)
}

/// Started from a workspace's terminal, the app has that workspace's variables.
fn layer(login: impl IntoIterator<Item = (String, String)>, workspace: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = login
        .into_iter()
        .filter(|(k, _)| !LEAKED.contains(&k.as_str()) && !k.starts_with("PULPO_") && !workspace.iter().any(|(w, _)| w == k))
        .collect();
    env.extend(workspace);
    env
}

pub fn env(workspace: Vec<(String, String)>) -> Vec<(String, String)> {
    layer(LOGIN.get().cloned().unwrap_or_else(current_env), workspace)
}

/// In its own process group, so it outlives the server.
pub fn run(script: &str, dir: &Path, workspace: Vec<(String, String)>, log: &Path) -> io::Result<Child> {
    let out = File::options().create(true).append(true).open(log)?;
    Command::new("sh")
        .args(["-c", script])
        .current_dir(dir)
        .env_clear()
        .envs(env(workspace))
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .process_group(0)
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get<'a>(env: &'a [(String, String)], name: &str) -> Option<&'a str> {
        env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    #[test]
    fn finds_a_program_on_the_path_or_keeps_its_name() {
        let sh = program("sh");
        assert!(sh.is_absolute() && sh.exists(), "{sh:?}");
        assert_eq!(program("no-such-program-here"), PathBuf::from("no-such-program-here"));
    }

    #[test]
    fn a_script_gets_the_login_environment_without_another_workspaces_variables() {
        let login = [
            ("PATH", "/opt/homebrew/bin:/usr/bin:/bin"),
            ("HOME", "/Users/me"),
            ("COMPOSE_FILE", "/elsewhere/compose.yaml"),
            ("COMPOSE_PROJECT_NAME", "shop-other"),
            ("COMPOSE_PATH_SEPARATOR", ";"),
            ("PORT", "30020"),
            ("PULPO_PORT", "30020"),
            ("PULPO_WORKSPACE_PATH", "/elsewhere"),
            ("APP_PORT", "8080"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        let env = layer(login, vec![("COMPOSE_PROJECT_NAME".into(), "shop-a".into()), ("APP_PORT".into(), "30011".into())]);
        assert_eq!(get(&env, "PATH"), Some("/opt/homebrew/bin:/usr/bin:/bin"));
        assert_eq!(get(&env, "HOME"), Some("/Users/me"));
        assert_eq!(get(&env, "COMPOSE_PROJECT_NAME"), Some("shop-a"));
        assert_eq!(get(&env, "APP_PORT"), Some("30011"));
        for leaked in ["COMPOSE_FILE", "COMPOSE_PATH_SEPARATOR", "PORT", "PULPO_PORT", "PULPO_WORKSPACE_PATH"] {
            assert_eq!(get(&env, leaked), None, "{leaked}");
        }
        assert_eq!(env.iter().filter(|(k, _)| k == "APP_PORT").count(), 1);
    }

    #[test]
    fn reads_the_environment_a_login_shell_prints() {
        let dir = crate::scratch("login-env");
        let shell = dir.join("shell");
        fs::write(&shell, "#!/bin/sh\necho 'Welcome!'\nPATH=/custom/bin:/usr/bin:/bin FAVORITE='a=b' exec /bin/sh -c \"$4\"\n").unwrap();
        fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let env = login_env(&shell, Duration::from_secs(5)).unwrap();
        assert_eq!(get(&env, "PATH"), Some("/custom/bin:/usr/bin:/bin"));
        assert_eq!(get(&env, "FAVORITE"), Some("a=b"));
        assert!(env.iter().all(|(k, _)| !k.contains("Welcome")));
    }

    #[test]
    fn gives_up_on_a_login_shell_that_hangs_or_fails() {
        let dir = crate::scratch("login-env-hang");
        let hang = dir.join("hang");
        fs::write(&hang, "#!/bin/sh\nexec sleep 30\n").unwrap();
        fs::set_permissions(&hang, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let started = Instant::now();
        assert_eq!(login_env(&hang, Duration::from_millis(500)), None);
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(login_env(&dir.join("missing"), Duration::from_secs(1)), None);
    }
}
