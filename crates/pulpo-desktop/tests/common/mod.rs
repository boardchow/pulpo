#![allow(dead_code)]

use std::fs::File;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pulpo_server::proto::{self, Frame, ToClient, ToServer};

pub struct Conn(UnixStream);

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
        stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let mut conn = Conn(stream);
        conn.send(&ToServer::Hello { protocol: proto::PROTOCOL });
        conn
    }

    pub fn send(&mut self, message: &ToServer) {
        use std::io::Write;
        self.0.write_all(&proto::encode(message)).unwrap();
    }

    pub fn hung_up(&mut self) {
        while proto::read_frame(&mut self.0).is_ok() {}
    }

    pub fn until(&mut self, pred: impl Fn(&ToClient) -> bool) -> ToClient {
        loop {
            if let Frame::Json(json) = proto::read_frame(&mut self.0).expect("the server hung up") {
                let message = serde_json::from_slice(&json).unwrap();
                if pred(&message) {
                    return message;
                }
            }
        }
    }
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

/// Its login shell is a stand-in that adds `<state>/login-bin` to the server's PATH.
pub fn serve_with_path(state: &Path, path: &str) -> Child {
    let log = File::options().create(true).append(true).open(state.join("server.log")).unwrap();
    let shell = state.join("login-shell");
    tool(state, "login-shell", &format!("PATH=\"{}:$PATH\" exec /bin/sh -c \"$4\"", state.join("login-bin").display()));
    Command::new(env!("CARGO_BIN_EXE_pulpo-desktop"))
        .arg("serve")
        .env("HOME", state.join("home"))
        .env("XDG_STATE_HOME", state.join("state"))
        .env("XDG_CONFIG_HOME", state.join("config"))
        .env("PULPO_DESKTOP_SERVER_IDLE_SECS", "1")
        .env("SHELL", shell)
        .env("PATH", path)
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap()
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
