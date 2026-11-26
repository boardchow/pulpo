#![allow(dead_code)]

use std::fs::File;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pulpo_server::proto::{self, Frame, ToClient, ToServer};
use pulpo_server::screen::Screen;

pub struct Conn(UnixStream);

pub enum Got {
    Message(ToClient),
    Screen(u32, Screen),
}

impl Conn {
    pub fn open(sock: &Path) -> Conn {
        let started = Instant::now();
        let stream = loop {
            match UnixStream::connect(sock) {
                Ok(stream) => break stream,
                Err(_) if started.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => panic!("no server at {}: {e}", sock.display()),
            }
        };
        stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        let mut conn = Conn(stream);
        conn.send(&ToServer::Hello { protocol: proto::PROTOCOL });
        conn
    }

    pub fn send(&mut self, message: &ToServer) {
        use std::io::Write;
        self.0.write_all(&proto::encode(message)).unwrap();
    }

    pub fn input(&mut self, id: u32, bytes: &[u8]) {
        use std::io::Write;
        self.0.write_all(&proto::input(id, bytes)).unwrap();
    }

    pub fn hung_up(&mut self) {
        while proto::read_frame(&mut self.0).is_ok() {}
    }

    pub fn next(&mut self) -> Got {
        loop {
            match proto::read_frame(&mut self.0).expect("the server hung up") {
                Frame::Json(json) => return Got::Message(serde_json::from_slice(&json).unwrap()),
                Frame::Output(id, json) => return Got::Screen(id, serde_json::from_slice(&json).unwrap()),
                Frame::Input(..) => {}
            }
        }
    }

    pub fn until(&mut self, pred: impl Fn(&ToClient) -> bool) -> ToClient {
        let started = Instant::now();
        loop {
            assert!(started.elapsed() < Duration::from_secs(30), "no such message within 30 s");
            if let Got::Message(message) = self.next()
                && pred(&message)
            {
                return message;
            }
        }
    }

    pub fn screen_until(&mut self, id: u32, limit: Duration, pred: impl Fn(&Screen) -> bool) -> Screen {
        let started = Instant::now();
        loop {
            assert!(started.elapsed() < limit, "no such screen within {limit:?}");
            if let Got::Screen(i, screen) = self.next()
                && i == id
                && pred(&screen)
            {
                return screen;
            }
        }
    }
}

pub fn text(screen: &Screen) -> String {
    screen.lines.iter().map(|l| l.runs.iter().map(|r| r.text.as_str()).collect::<String>() + "\n").collect()
}

// Socket paths are limited to 104 bytes, so not the usual temp dir.
pub fn state() -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let state = PathBuf::from(format!("/tmp/pa-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state).unwrap();
    state
}

pub fn serve(state: &Path) -> Child {
    serve_with_path(state, &format!("{}:{}", state.join("bin").display(), std::env::var("PATH").unwrap_or_default()))
}

/// Its login shell is a stand-in that adds `<state>/login-bin` to the server's PATH; with only `-l`, an interactive sh.
pub fn serve_with_path(state: &Path, path: &str) -> Child {
    serve_command(state, path).spawn().unwrap()
}

pub fn serve_command(state: &Path, path: &str) -> Command {
    let log = File::options().create(true).append(true).open(state.join("server.log")).unwrap();
    let shell = state.join("login-shell");
    let interactive = "[ $# = 1 ] && PS1='pulpo$ ' BASH_SILENCE_DEPRECATION_WARNING=1 exec /bin/sh -i";
    tool(state, "login-shell", &format!("export PATH=\"{}:$PATH\"\n{interactive}\nexec /bin/sh -c \"$4\"", state.join("login-bin").display()));
    // Not the default agent, which npx downloads.
    if !state.join("config/pulpo-desktop/agents.toml").exists() {
        std::fs::create_dir_all(state.join("config/pulpo-desktop")).unwrap();
        std::fs::write(state.join("config/pulpo-desktop/agents.toml"), "[[agent]]\nname = \"None\"\ncommand = \"/nonexistent/agent\"\n").unwrap();
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pulpo-desktop"));
    cmd.arg("serve")
        .env_remove("PULPO_DESKTOP_TAB")
        .env("HOME", state.join("home"))
        .env("XDG_STATE_HOME", state.join("state"))
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("PULPO_DESKTOP_SERVER_IDLE_SECS", "1")
        .env("SHELL", shell)
        .env("PATH", path)
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    cmd
}

/// Terminals keep a server running: a failed test must not leave it and its shells behind.
pub struct KillOnPanic(pub u32);

impl Drop for KillOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let _ = Command::new("kill").args(["-9", &self.0.to_string()]).status();
        }
    }
}

/// The server only upgrades to a build newer than its own.
pub fn newer_build(state: &Path) -> PathBuf {
    let (exe, copy) = (Path::new(env!("CARGO_BIN_EXE_pulpo-desktop")), state.join("newer-pulpo-desktop"));
    std::fs::copy(exe, &copy).unwrap();
    let built = std::fs::metadata(exe).unwrap().modified().unwrap();
    File::options().write(true).open(&copy).unwrap().set_modified(built + Duration::from_secs(2)).unwrap();
    copy
}

pub fn upgrade(conn: &mut Conn, state: &Path) {
    conn.send(&ToServer::Upgrade { exe: newer_build(state) });
    conn.hung_up();
    *conn = Conn::open(&sock(state));
}

pub fn tool(dir: &Path, name: &str, body: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(dir.join(name), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

pub fn sock(state: &Path) -> PathBuf {
    state.join("state/pulpo-desktop/server/sock")
}

pub fn repo_with_origin(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "--bare", "origin.git"]);
    git(dir, &["init", "-q", "shop"]);
    let shop = dir.join("shop");
    std::fs::write(shop.join("README.md"), "shop\n").unwrap();
    git(&shop, &["add", "."]);
    git(&shop, &["commit", "-q", "-m", "first"]);
    git(&shop, &["remote", "add", "origin", "../origin.git"]);
    git(&shop, &["push", "-q", "-u", "origin", "main"]);
    git(&shop, &["remote", "set-head", "origin", "main"]);
    shop
}

pub fn git(dir: &Path, args: &[&str]) {
    git_out(dir, args);
}

pub fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "init.defaultBranch=main"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

pub fn fake_agent() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_fake-agent"))
}

pub fn agents_toml(state: &Path, extra_env: &[(&str, &str)]) {
    let dir = state.join("config/pulpo-desktop");
    std::fs::create_dir_all(&dir).unwrap();
    let env: Vec<String> = extra_env.iter().map(|(k, v)| format!("{k} = {v:?}")).collect();
    let toml = format!("[[agent]]\nname = \"Fake\"\ncommand = {:?}\nenv = {{ {} }}\n", fake_agent().display().to_string(), env.join(", "));
    std::fs::write(dir.join("agents.toml"), toml).unwrap();
}
