use std::fs::{self, File};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::proto::{self, Frame, ToClient, ToServer};
use crate::workspaces::{self, Phase, Workspace};
use crate::worktree::{self, Worktree};
use crate::{paths, projects, scripts};

const IDLE: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_millis(250);
const BACKLOG: usize = 4096;
const MAX_SOCKET_PATH: usize = 103;

pub fn dir() -> PathBuf {
    paths::state_dir().join("server")
}

pub fn socket() -> PathBuf {
    dir().join("sock")
}

enum Event {
    Connected(UnixStream),
    Request(u64, Frame),
    Disconnected(u64),
    Made(u64, Result<Box<(Workspace, Vec<String>)>, String>),
    Stopped(u64, u64),
}

struct Client {
    id: u64,
    frames: SyncSender<Vec<u8>>,
    stream: UnixStream,
}

struct Server {
    clients: Vec<Client>,
    next_client: u64,
    events: Sender<Event>,
    idle_since: Instant,
    idle: Duration,
    scripts: Vec<(u64, Child)>,
    creating: usize,
    stopping: Vec<u64>,
    /// Its own build, from when it started (the file may since be newer).
    built: u64,
}

pub fn serve(args: &[String]) -> Result<()> {
    match args {
        [] => start(),
        _ => bail!("usage: pulpo-app serve"),
    }
}

fn start() -> Result<()> {
    let path = socket();
    if path.as_os_str().len() > MAX_SOCKET_PATH {
        bail!("the server can't listen on {}: a socket path is at most {MAX_SOCKET_PATH} bytes, so the state folder is too long", path.display());
    }
    let dir = dir();
    fs::create_dir_all(&dir)?;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
    // One server per account: the lock is held as long as the server runs.
    let lock = File::create(dir.join("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Ok(());
    }
    if let Err(e) = workspaces::settle(|pid| unsafe { libc::kill(pid, 0) } == 0) {
        eprintln!("{e:#}");
    }
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("listening on {}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    eprintln!("pulpo-app server started, pid {}", std::process::id());
    let (mut server, rx) = Server::new(listener);
    server.serve(&rx);
    Ok(())
}

impl Server {
    fn new(listener: UnixListener) -> (Server, Receiver<Event>) {
        let (tx, rx) = mpsc::channel();
        let accept_tx = tx.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if accept_tx.send(Event::Connected(stream)).is_err() {
                    return;
                }
            }
        });
        let idle = std::env::var("PULPO_APP_SERVER_IDLE_SECS").ok().and_then(|s| s.parse().ok()).map_or(IDLE, Duration::from_secs);
        let server = Server {
            clients: Vec::new(),
            next_client: 1,
            events: tx,
            idle_since: Instant::now(),
            idle,
            scripts: Vec::new(),
            creating: 0,
            stopping: Vec::new(),
            built: built(&std::env::current_exe().unwrap_or_default()),
        };
        (server, rx)
    }

    fn serve(&mut self, rx: &Receiver<Event>) {
        self.run(rx);
        let _ = fs::remove_file(socket());
        eprintln!("pulpo-app server stopped: idle");
    }

    fn run(&mut self, rx: &Receiver<Event>) {
        loop {
            match rx.recv_timeout(TICK) {
                Ok(event) => self.handle(event),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.reap();
            if !self.clients.is_empty() || !self.scripts.is_empty() || self.creating > 0 || !self.stopping.is_empty() {
                self.idle_since = Instant::now();
            } else if self.idle_since.elapsed() >= self.idle {
                return;
            }
        }
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Connected(stream) => self.connect(stream),
            Event::Disconnected(client) => self.clients.retain(|c| c.id != client),
            Event::Request(client, Frame::Json(json)) => match serde_json::from_slice::<ToServer>(&json) {
                Ok(request) => self.request(client, request),
                Err(e) => self.send(client, &ToClient::Error { message: format!("bad request: {e}") }),
            },
            Event::Request(_, Frame::Output(..) | Frame::Input(..)) => {}
            Event::Made(client, made) => {
                self.creating -= 1;
                match made {
                    Ok(made) => {
                        let (ws, notes) = *made;
                        if let Err(e) = self.set_up(&ws, notes) {
                            let wt = ws.worktree.as_ref().expect("isolated");
                            if let Ok(log) = fresh_log("setup", wt, &format!("{e:#}\n")) {
                                let _ = workspaces::set_phase(ws.id, Phase::SetupFailed { log });
                            }
                        }
                        self.broadcast();
                    }
                    Err(message) => self.send(client, &ToClient::Error { message }),
                }
            }
            Event::Stopped(client, id) => {
                self.stopping.retain(|&s| s != id);
                self.request(client, ToServer::Delete { id });
            }
        }
    }

    fn request(&mut self, client: u64, request: ToServer) {
        match request {
            ToServer::Hello { protocol } => {
                let exe = std::env::current_exe().unwrap_or_default();
                let hello = ToClient::Hello { protocol: proto::PROTOCOL, pid: std::process::id(), exe, built: self.built };
                self.send(client, &hello);
                // An app that speaks another protocol only gets to upgrade.
                if protocol == proto::PROTOCOL {
                    self.send(client, &ToClient::Workspaces { list: workspaces::all() });
                }
            }
            ToServer::Upgrade { .. } => eprintln!("not handled yet: {request:?}"),
            ToServer::Create { repo, name, branch, isolated: true } => {
                self.creating += 1;
                let tx = self.events.clone();
                std::thread::spawn(move || {
                    let made = worktree::config(&repo, &repo).and_then(|(config, _)| workspaces::add_isolated(&repo, &name, branch.as_deref(), &config));
                    if made.is_ok() {
                        projects::register(&repo);
                    }
                    let _ = tx.send(Event::Made(client, made.map(Box::new).map_err(|e| format!("{e:#}"))));
                });
            }
            other => match self.change(client, other) {
                Ok(()) => self.broadcast(),
                Err(e) => self.send(client, &ToClient::Error { message: format!("{e:#}") }),
            },
        }
    }

    fn change(&mut self, client: u64, request: ToServer) -> Result<()> {
        let find = |id| workspaces::all().into_iter().find(|w| w.id == id).with_context(|| format!("no workspace {id}"));
        match request {
            ToServer::Create { repo, .. } => {
                workspaces::add_folder(&repo)?;
                projects::register(&repo);
            }
            ToServer::Rename { id, label } => workspaces::rename(id, &label)?,
            ToServer::Delete { id } => {
                let ws = find(id)?;
                let running = self.scripts.iter().position(|(s, _)| *s == id);
                match (&ws.worktree, &ws.phase) {
                    (_, Phase::Removing { .. }) => {}
                    _ if self.stopping.contains(&id) => {}
                    _ if let Some(i) = running => {
                        let (_, child) = self.scripts.remove(i);
                        self.stopping.push(id);
                        let tx = self.events.clone();
                        std::thread::spawn(move || {
                            stop(child);
                            let _ = tx.send(Event::Stopped(client, id));
                        });
                    }
                    (Some(wt), _) => {
                        let script = worktree::removal_script(wt, &std::env::current_exe()?);
                        self.start(id, wt, &script, &wt.repo, fresh_log("remove", wt, "")?, |pid, log| Phase::Removing { pid, log })?;
                    }
                    (None, _) => workspaces::forget(id)?,
                }
            }
            ToServer::ResetDatabase { id } => {
                let ws = find(id)?;
                let no_database = || anyhow::anyhow!("This workspace has no database to reset.");
                let wt = ws.worktree.as_ref().ok_or_else(no_database)?;
                if !matches!(ws.phase, Phase::Ready | Phase::SetupFailed { .. }) {
                    bail!("Workspace {} is busy: wait for it to finish.", ws.label);
                }
                let (config, _) = worktree::config(&ws.repo, &ws.root)?;
                let script = worktree::reset_db_script(wt, &config).ok_or_else(no_database)?;
                self.start(id, wt, &script, &ws.root, fresh_log("reset", wt, "")?, |pid, log| Phase::SettingUp { pid, log })?;
            }
            ToServer::Hello { .. } | ToServer::Upgrade { .. } => {}
        }
        Ok(())
    }

    fn set_up(&mut self, ws: &Workspace, mut notes: Vec<String>) -> Result<()> {
        let wt = ws.worktree.as_ref().expect("isolated");
        let (config, warnings) = worktree::config(&ws.repo, &ws.root)?;
        notes.extend(warnings.iter().map(|w| format!("! {w}")));
        let script = worktree::setup_script(wt, &config, &notes);
        self.start(ws.id, wt, &script, &ws.root, fresh_log("setup", wt, "")?, |pid, log| Phase::SettingUp { pid, log })
    }

    fn start(&mut self, id: u64, wt: &Worktree, script: &str, dir: &Path, log: PathBuf, phase: fn(i32, PathBuf) -> Phase) -> Result<()> {
        let child = scripts::run(script, dir, &worktree::env(wt), &log)?;
        let pid = child.id() as i32;
        self.scripts.push((id, child));
        workspaces::set_phase(id, phase(pid, log))
    }

    /// Only the phase its own script set: a removal started meanwhile keeps its own.
    fn reap(&mut self) {
        let mut ended = Vec::new();
        self.scripts.retain_mut(|(id, child)| match child.try_wait() {
            Ok(None) => true,
            status => {
                ended.push((*id, child.id() as i32, status.ok().flatten().is_some_and(|s| s.success())));
                false
            }
        });
        if ended.is_empty() {
            return;
        }
        let list = workspaces::all();
        for (id, pid, ok) in ended {
            let phase = match list.iter().find(|w| w.id == id).map(|w| w.phase.clone()) {
                Some(Phase::SettingUp { pid: p, .. }) if p == pid && ok => Phase::Ready,
                Some(Phase::SettingUp { pid: p, log }) if p == pid => Phase::SetupFailed { log },
                Some(Phase::Removing { pid: p, log }) if p == pid && !ok => Phase::RemoveFailed { log },
                _ => continue,
            };
            if let Err(e) = workspaces::set_phase(id, phase) {
                eprintln!("{e:#}");
            }
        }
        self.broadcast();
    }

    fn broadcast(&mut self) {
        let frame = proto::encode(&ToClient::Workspaces { list: workspaces::all() });
        for i in (0..self.clients.len()).rev() {
            self.deliver(i, frame.clone());
        }
    }

    fn connect(&mut self, stream: UnixStream) {
        let (Ok(mut reader), Ok(mut writer)) = (stream.try_clone(), stream.try_clone()) else { return };
        let id = self.next_client;
        self.next_client += 1;
        let (frames, queue) = mpsc::sync_channel::<Vec<u8>>(BACKLOG);
        std::thread::spawn(move || {
            for frame in queue {
                if writer.write_all(&frame).is_err() {
                    return;
                }
            }
        });
        let tx = self.events.clone();
        std::thread::spawn(move || {
            while let Ok(frame) = proto::read_frame(&mut reader) {
                if tx.send(Event::Request(id, frame)).is_err() {
                    return;
                }
            }
            let _ = tx.send(Event::Disconnected(id));
        });
        self.clients.push(Client { id, frames, stream });
    }

    fn send(&mut self, client: u64, message: &ToClient) {
        if let Some(i) = self.clients.iter().position(|c| c.id == client) {
            self.deliver(i, proto::encode(message));
        }
    }

    /// An app too slow to keep up is dropped rather than holding up the server; it reconnects.
    fn deliver(&mut self, i: usize, frame: Vec<u8>) {
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) = self.clients[i].frames.try_send(frame) {
            let client = self.clients.remove(i);
            let _ = client.stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// The whole group, TERM first so Compose and git can clean up, then KILL for what's left.
fn stop(mut child: Child) {
    let group = -(child.id() as i32);
    unsafe { libc::kill(group, libc::SIGTERM) };
    let grace = Instant::now() + Duration::from_secs(2);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < grace {
        std::thread::sleep(Duration::from_millis(50));
    }
    unsafe { libc::kill(group, libc::SIGKILL) };
    let _ = child.wait();
}

fn fresh_log(kind: &str, wt: &Worktree, text: &str) -> std::io::Result<PathBuf> {
    let log = scripts::log_path(kind, &wt.project);
    fs::create_dir_all(log.parent().expect("in the logs folder"))?;
    fs::write(&log, text)?;
    Ok(log)
}

pub fn built(exe: &Path) -> u64 {
    fs::metadata(exe)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_socket_path_too_long() {
        paths::use_test_root(&crate::scratch("long-socket").join("a".repeat(100)));
        let error = format!("{:#}", serve(&[]).unwrap_err());
        assert!(error.contains("too long"), "{error}");
    }
}
