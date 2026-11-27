use std::collections::HashMap;
use std::convert::Infallible;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::chat::ChatEvent;
use crate::changes::Comment;
use crate::chats::{self, Chats, SavedChat};
use crate::proto::{self, Frame, PullInfo, PullState, TermInfo, ToClient, ToServer};
use crate::pty::Pty;
use crate::pulls::{self, Pull};
use crate::stopping::Stopping;
use crate::terminal::{self, Terminal};
use crate::transcript::Entry;
use crate::workspaces::{self, Phase, Workspace};
use crate::worktree::{self, Worktree};
use crate::{agents, git, paths, projects, pty, screen, scripts};

/// Bumped when `Resume` changes so that an older server can't read it.
const RESUME: u32 = 3;

const IDLE: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_millis(250);
const BACKLOG: usize = 4096;
/// Screen frames can be hundreds of KB each, so an app's queue is bounded in bytes too.
const BACKLOG_BYTES: usize = 32 << 20;
/// Output chunks in flight; when full, a program printing faster waits, as in any terminal.
const OUTPUT: usize = 64;
const INPUT: usize = 256;
const INPUT_BYTES: usize = 8 << 20;
const FRAME: Duration = Duration::from_millis(16);
const MAX_SOCKET_PATH: usize = 103;

/// Started in one of our own terminals: a development build, which must not attach to the server that owns that terminal.
pub fn nested() -> bool {
    std::env::var_os("PULPO_DESKTOP_TAB").is_some()
}

pub fn dir() -> PathBuf {
    paths::state_dir().join(if nested() { "server-nested" } else { "server" })
}

pub fn socket() -> PathBuf {
    dir().join("sock")
}

enum Event {
    Connected(UnixStream),
    Request(u64, Frame),
    Disconnected(u64),
    Reserved,
    Made(u64, Result<Box<(Workspace, Vec<String>)>, String>),
    Stopped(u64, u64),
    Output(u32, Vec<u8>),
    Eof(u32),
    Chat(u64, ChatEvent),
    /// `None` when gh wasn't asked: the branch's pull request is done.
    Pull(u64, Option<String>, Option<Result<Option<Pull>, String>>),
}

/// Ends the creation even when its thread panics: `creating` must come back to zero.
struct Creation {
    tx: SyncSender<Event>,
    client: u64,
    reserved: Option<u64>,
    made: Option<Result<Box<(Workspace, Vec<String>)>, String>>,
}

impl Drop for Creation {
    fn drop(&mut self) {
        let made = self.made.take().unwrap_or_else(|| {
            if let Some(id) = self.reserved {
                let _ = workspaces::forget(id);
            }
            Err("Creating the workspace stopped unexpectedly.".into())
        });
        let _ = self.tx.send(Event::Made(self.client, made));
    }
}

struct Client {
    id: u64,
    frames: SyncSender<Vec<u8>>,
    stream: UnixStream,
    queued: Arc<AtomicUsize>,
    watching: Vec<u32>,
    showing: Option<u64>,
}

struct Live {
    terminal: Terminal,
    /// Written by its own thread: a program that doesn't read would otherwise block every terminal.
    input: Input,
    reader: Option<JoinHandle<()>>,
    dirty: bool,
    framed: Instant,
    eof: bool,
    exited: Option<Instant>,
    stopping: Option<Stopping>,
}

struct Input {
    tx: SyncSender<Vec<u8>>,
    queued: Arc<AtomicUsize>,
}

impl Input {
    /// False when the program has left more than `INPUT_BYTES` unread: the bytes are dropped.
    fn send(&self, bytes: Vec<u8>) -> bool {
        let len = bytes.len();
        let taken = self.queued.fetch_add(len, Ordering::Relaxed) + len <= INPUT_BYTES && self.tx.try_send(bytes).is_ok();
        if !taken {
            self.queued.fetch_sub(len, Ordering::Relaxed);
        }
        taken
    }
}

impl Live {
    fn info(&self) -> TermInfo {
        let t = &self.terminal;
        TermInfo { id: t.id, tag: t.tag.clone(), workspace: t.workspace, title: t.title.clone(), cwd: t.cwd.clone(), working: t.working(Instant::now()), unread: t.unread }
    }
}

struct Server {
    clients: Vec<Client>,
    next_client: u64,
    terminals: Vec<Live>,
    next_terminal: u32,
    /// The terminals last sent to the apps.
    sent: Vec<TermInfo>,
    /// Client and workspace id: deleted once its terminals are gone.
    deleting: Vec<(u64, u64)>,
    wake: (OwnedFd, OwnedFd),
    events: SyncSender<Event>,
    idle_since: Instant,
    idle: Duration,
    /// Workspace id and pid: still children after an upgrade, so reaped with `waitpid`.
    scripts: Vec<(u64, i32)>,
    creating: usize,
    /// Workspace id and pid.
    stopping: Vec<(u64, i32)>,
    /// Scripts still running that a server which died started.
    orphans: usize,
    /// Its own build, from when it started (the file may since be newer).
    built: u64,
    lock: File,
    listener: RawFd,
    upgrade: Option<(u64, PathBuf)>,
    kept: Vec<Reopen>,
    chats: Chats,
    comments: HashMap<u64, Vec<Comment>>,
    /// Workspace, root, done branch and the ids already sent, for the thread that asks gh.
    jobs: mpsc::Sender<(u64, PathBuf, Option<String>, Vec<String>)>,
    poll: Duration,
    polls: HashMap<u64, pulls::Schedule>,
    pulls: Vec<PullInfo>,
    store: pulls::Store,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct Reopen {
    tag: String,
    workspace: u64,
    cwd: PathBuf,
    rows: u16,
    cols: u16,
}

#[derive(Serialize, Deserialize)]
struct Resume {
    version: u32,
    lock: RawFd,
    listener: RawFd,
    scripts: Vec<(u64, i32)>,
    #[serde(default)]
    next_terminal: u32,
    #[serde(default)]
    terminals: Vec<SavedTerminal>,
    #[serde(default)]
    chats: Vec<SavedChat>,
    #[serde(default)]
    comments: Vec<(u64, Vec<Comment>)>,
}

#[derive(Serialize, Deserialize)]
struct SavedTerminal {
    id: u32,
    tag: String,
    workspace: u64,
    cwd: PathBuf,
    title: String,
    unread: bool,
    master: RawFd,
    pid: i32,
    rows: u16,
    cols: u16,
    buffer_file: PathBuf,
    #[serde(default)]
    modes: Option<(u32, u8)>,
}

pub fn serve(args: &[String]) -> Result<()> {
    match args {
        [flag, file] if flag == "--check-resume" => read_resume(Path::new(file)).map(drop),
        [flag, file] if flag == "--resume" => resume(Path::new(file)),
        [] => start(),
        _ => bail!("usage: pulpo-desktop serve"),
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
    // The workspaces are shared: only the main server decides their phases.
    if !nested()
        && let Err(e) = settle_at_start()
    {
        eprintln!("{e:#}");
    }
    remove_buffer_files();
    let _ = fs::remove_file(&path);
    let listener = UnixListener::bind(&path).with_context(|| format!("listening on {}", path.display()))?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    scripts::capture_login_env();
    eprintln!("pulpo-desktop server started, pid {}", std::process::id());
    let (mut server, rx) = Server::new(lock, listener)?;
    server.reopen();
    server.broadcast();
    server.serve(&rx);
    Ok(())
}

/// Holding the lock, no creation can still be running: creations never outlive their server.
fn settle_at_start() -> Result<()> {
    workspaces::settle(|pid, log| log.is_some_and(|log| running(pid, log)))
}

fn resume(file: &Path) -> Result<()> {
    let saved = read_resume(file)?;
    let _ = fs::remove_file(file);
    let (lock, listener) = unsafe { (File::from_raw_fd(saved.lock), UnixListener::from_raw_fd(saved.listener)) };
    set_cloexec(lock.as_raw_fd(), true)?;
    set_cloexec(listener.as_raw_fd(), true)?;
    // Before the login shell starts: only this server's own threads may hold a terminal's end.
    let mut kept = Vec::new();
    for t in saved.terminals {
        match set_cloexec(t.master, true) {
            Ok(()) => kept.push((unsafe { Pty::from_raw(t.master, t.pid) }, t)),
            Err(e) => eprintln!("terminal {} not kept: {e}", t.id),
        }
    }
    let mut chats = Vec::new();
    for c in saved.chats {
        match set_cloexec(c.stdin, true).and_then(|()| set_cloexec(c.stdout, true)) {
            Ok(()) => chats.push(c),
            Err(e) => eprintln!("the agent of workspace {} not kept: {e}", c.workspace),
        }
    }
    scripts::capture_login_env();
    let (mut server, rx) = Server::new(lock, listener)?;
    server.scripts = saved.scripts;
    server.next_terminal = saved.next_terminal.max(1);
    server.comments = saved.comments.into_iter().collect();
    for (pty, t) in kept {
        let mut terminal = Terminal::new(t.id, t.tag, t.workspace, t.cwd, pty, t.rows, t.cols);
        terminal.replay(&fs::read(&t.buffer_file).unwrap_or_default(), t.modes);
        (terminal.title, terminal.unread) = (t.title, t.unread);
        if let Err(e) = server.add(terminal) {
            eprintln!("terminal {} not kept: {e}", t.id);
        }
    }
    remove_buffer_files();
    let list = workspaces::load().unwrap_or_default();
    for chat in chats {
        server.chats.adopt(chat, &list);
    }
    let (scripts, terminals, chats) = (server.scripts.len(), server.terminals.len(), server.chats.running().count());
    eprintln!("pulpo-desktop server upgraded, pid {}, {scripts} script(s) kept, {terminals} terminal(s) kept, {chats} chat(s) kept", std::process::id());
    server.broadcast();
    server.serve(&rx);
    Ok(())
}

fn read_resume(file: &Path) -> Result<Resume> {
    let saved: Resume = serde_json::from_slice(&fs::read(file)?).context("reading the upgrade state")?;
    if saved.version > RESUME {
        bail!("upgrade state version {} is newer than {RESUME}", saved.version);
    }
    Ok(saved)
}

impl Server {
    fn new(lock: File, listener: UnixListener) -> Result<(Server, Receiver<Event>)> {
        let (tx, rx) = mpsc::sync_channel(OUTPUT);
        let fd = listener.as_raw_fd();
        let accept_tx = tx.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if accept_tx.send(Event::Connected(stream)).is_err() {
                    return;
                }
            }
        });
        let chat_tx = tx.clone();
        let (jobs, todo) = mpsc::channel::<(u64, PathBuf, Option<String>, Vec<String>)>();
        let pull_tx = tx.clone();
        std::thread::spawn(move || {
            for (workspace, root, done, known) in todo {
                let branch = git::branch(&root);
                let answer = (done.is_none() || branch != done).then(|| pulls::fetch(&root, branch.as_deref(), |id| known.iter().any(|k| k == id)));
                if pull_tx.send(Event::Pull(workspace, branch, answer)).is_err() {
                    return;
                }
            }
        });
        let idle = std::env::var("PULPO_DESKTOP_SERVER_IDLE_SECS").ok().and_then(|s| s.parse().ok()).map_or(IDLE, Duration::from_secs);
        let poll = std::env::var("PULPO_DESKTOP_PR_POLL_SECS").ok().and_then(|s| s.parse().ok()).map_or(pulls::POLL, Duration::from_secs);
        let server = Server {
            clients: Vec::new(),
            next_client: 1,
            terminals: Vec::new(),
            next_terminal: 1,
            sent: Vec::new(),
            deleting: Vec::new(),
            wake: pipe()?,
            events: tx,
            idle_since: Instant::now(),
            idle,
            scripts: Vec::new(),
            creating: 0,
            stopping: Vec::new(),
            orphans: 0,
            built: built(&std::env::current_exe().unwrap_or_default()),
            lock,
            listener: fd,
            upgrade: None,
            kept: Vec::new(),
            chats: Chats::new(move |workspace, event| {
                let _ = chat_tx.send(Event::Chat(workspace, event));
            }),
            comments: HashMap::new(),
            jobs,
            poll,
            polls: HashMap::new(),
            pulls: Vec::new(),
            store: pulls::Store::load(),
        };
        Ok((server, rx))
    }

    fn serve(&mut self, rx: &Receiver<Event>) {
        self.run(rx);
        let _ = fs::remove_file(socket());
        eprintln!("pulpo-desktop server stopped: idle");
    }

    fn run(&mut self, rx: &Receiver<Event>) {
        let mut housekept = Instant::now();
        loop {
            match rx.recv_timeout(self.next_frame().unwrap_or(TICK)) {
                Ok(event) => self.handle(event),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            for event in rx.try_iter().collect::<Vec<_>>() {
                self.handle(event);
            }
            if self.upgrade.is_some() && self.chats.working() && self.chats.release() {
                self.broadcast();
            }
            // Threads creating or stopping, and terminals closing, can't be handed over: wait for them.
            if self.creating == 0
                && self.stopping.is_empty()
                && self.deleting.is_empty()
                && self.terminals.iter().all(|t| t.stopping.is_none())
                && self.upgrade.is_some()
                && self.chats.busy() == 0
                && self.chats.hold()
                && let Some((client, exe)) = self.upgrade.take()
            {
                self.push_chats();
                let error = self.upgrade_to(&exe, rx);
                self.chats.release();
                self.broadcast();
                let _ = fs::remove_file(dir().join("upgrade.json"));
                remove_buffer_files();
                eprintln!("upgrade to {} failed: {error:#}", exe.display());
                self.send(client, &ToClient::Error { message: format!("the Pulpo app server could not upgrade: {error:#}") });
            }
            if housekept.elapsed() >= TICK {
                self.reap();
                self.watch();
                self.reap_terminals();
                self.ask_gh();
                let now = Instant::now();
                self.terminals.iter_mut().for_each(|t| t.terminal.settle(now));
                housekept = Instant::now();
            }
            self.frames();
            self.push_terminals();
            self.push_chats();
            if !self.clients.is_empty()
                || !self.terminals.is_empty()
                || (!nested() && self.chats.running().next().is_some())
                || !self.scripts.is_empty()
                || self.creating > 0
                || !self.stopping.is_empty()
                || self.orphans > 0
            {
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
            Event::Request(client, Frame::Input(id, bytes)) => self.type_into(client, id, bytes),
            Event::Request(_, Frame::Output(..)) => {}
            Event::Output(id, bytes) => {
                let Some(t) = self.live(id) else { return };
                let reply = t.terminal.feed(&bytes);
                if !reply.is_empty() {
                    t.input.send(reply);
                }
                t.dirty = true;
                if let Some(text) = t.terminal.copied.take() {
                    self.to_watchers(id, proto::encode(&ToClient::Copied { id, text }));
                }
            }
            Event::Eof(id) => {
                if let Some(t) = self.live(id) {
                    t.eof = true;
                }
            }
            Event::Reserved => self.broadcast(),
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
                    }
                    Err(message) => self.send(client, &ToClient::Error { message }),
                }
                self.broadcast();
            }
            Event::Stopped(client, id) => {
                self.stopping.retain(|&(s, _)| s != id);
                self.request(client, ToServer::Delete { id });
            }
            Event::Chat(workspace, event) => {
                if matches!(event, ChatEvent::Entry(Entry::Ended { .. }))
                    && let Some(schedule) = self.polls.get_mut(&workspace)
                {
                    schedule.poll_now();
                }
                self.chats.event(workspace, event);
            }
            Event::Pull(workspace, branch, answer) => self.pulled(workspace, branch, answer),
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
                    self.send(client, &ToClient::Terminals { list: self.terminals.iter().map(Live::info).collect() });
                    let names = agents::load().map(|list| list.into_iter().map(|a| a.name).collect()).unwrap_or_default();
                    self.send(client, &ToClient::Agents { names });
                    for (workspace, list) in self.comments.clone() {
                        self.send(client, &ToClient::Comments { workspace, list });
                    }
                    self.send(client, &ToClient::Chats { list: self.chats.info(), upgrade_waiting: self.upgrade_waiting() });
                    self.send(client, &ToClient::Pulls { list: self.pulls.clone() });
                }
            }
            ToServer::Spawn { workspace, rows, cols } => match self.spawn(workspace, rows, cols) {
                Ok(id) => {
                    self.push_terminals();
                    self.send(client, &ToClient::Spawned { workspace, id });
                }
                Err(e) => self.send(client, &ToClient::Error { message: format!("could not start a terminal: {e:#}") }),
            },
            ToServer::Run { workspace, terminal, command, rows, cols } => match self.run_command(client, workspace, terminal, &command, rows, cols) {
                Ok(id) => self.send(client, &ToClient::Spawned { workspace, id }),
                Err(e) => self.send(client, &ToClient::Error { message: format!("could not run the command: {e:#}") }),
            },
            ToServer::Resize { id, rows, cols } => {
                if let Some(i) = self.terminals.iter().position(|t| t.terminal.id == id) {
                    self.terminals[i].terminal.resize(rows, cols);
                    self.frame(i, true);
                }
            }
            ToServer::Close { id } => self.close(id),
            ToServer::Watch { ids } => self.watch_screens(client, ids),
            ToServer::Seen { id } => {
                if let Some(t) = self.live(id) {
                    t.terminal.seen();
                }
            }
            ToServer::Scroll { id, delta } => self.edit_screen(id, |t| t.scroll(delta)),
            ToServer::Select { id, kind, start, end } => self.edit_screen(id, |t| t.select(kind, start, end)),
            ToServer::ClearSelection { id } => self.edit_screen(id, |t| t.term_mut().selection = None),
            ToServer::Copy { id } => {
                let text = self.live(id).and_then(|t| t.terminal.term().selection_to_string()).unwrap_or_default();
                self.send(client, &ToClient::Copied { id, text });
            }
            ToServer::Upgrade { exe } if built(&exe) <= self.built => {
                eprintln!("not upgrading to {}: already running this build or newer", exe.display());
                self.send(client, &ToClient::Error { message: "The Pulpo app server is already running this build or newer.".into() });
            }
            ToServer::Upgrade { exe } => self.upgrade = Some((client, exe)),
            ToServer::Comments { workspace, list } => {
                if workspaces::all().iter().any(|w| w.id == workspace) {
                    if list.is_empty() {
                        self.comments.remove(&workspace);
                    } else {
                        self.comments.insert(workspace, list.clone());
                    }
                    self.send_all(proto::encode(&ToClient::Comments { workspace, list }));
                }
            }
            ToServer::Chat { workspace } => {
                self.push_chats();
                if let Some(c) = self.clients.iter_mut().find(|c| c.id == client) {
                    c.showing = workspace;
                }
                if let Some(workspace) = workspace {
                    if nested()
                        && let Ok(list) = workspaces::load()
                    {
                        self.chats.show(workspace, &list);
                    }
                    let (entries, skipped) = self.chats.transcript(workspace);
                    self.send(client, &ToClient::Transcript { workspace, entries, skipped });
                }
            }
            request @ (ToServer::Prompt { .. }
            | ToServer::Cancel { .. }
            | ToServer::Answer { .. }
            | ToServer::SetMode { .. }
            | ToServer::SetOption { .. }
            | ToServer::NewSession { .. }
            | ToServer::ChatSeen { .. }
            | ToServer::RetryChat { .. }
            | ToServer::Unqueue { .. }) => match self.chats.request(request) {
                Ok(Some(reply)) => self.send(client, &reply),
                Ok(None) => {}
                Err(e) => self.send(client, &ToClient::Error { message: format!("{e:#}") }),
            },
            ToServer::WatchPull { workspace, on } => {
                if workspaces::all().iter().any(|w| w.id == workspace) {
                    self.store.off.retain(|&w| w != workspace);
                    if !on {
                        self.store.off.push(workspace);
                    }
                    self.store.save();
                    self.pulls.iter_mut().filter(|p| p.workspace == workspace).for_each(|p| p.watching = on);
                    self.push_pulls();
                }
            }
            ToServer::Create { repo, name, branch, isolated: true, agent } => {
                self.creating += 1;
                let tx = self.events.clone();
                std::thread::spawn(move || {
                    let mut creation = Creation { tx: tx.clone(), client, reserved: None, made: None };
                    let made = worktree::config(&repo, &repo).and_then(|(config, _)| {
                        workspaces::add_isolated(&repo, &name, branch.as_deref(), &config, |id| {
                            creation.reserved = Some(id);
                            let _ = tx.send(Event::Reserved);
                        })
                    });
                    if let Ok((ws, _)) = &made {
                        projects::register(&repo);
                        chats::choose(ws.id, agent);
                    }
                    creation.made = Some(made.map(Box::new).map_err(|e| format!("{e:#}")));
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
            ToServer::Create { repo, agent, .. } => {
                let ws = workspaces::add_folder(&repo)?;
                projects::register(&repo);
                chats::choose(ws.id, agent);
            }
            ToServer::Rename { id, label } => workspaces::rename(id, &label)?,
            ToServer::Delete { id } => {
                let ws = find(id)?;
                let open: Vec<u32> = self.terminals.iter().filter(|t| t.terminal.workspace == id).map(|t| t.terminal.id).collect();
                open.into_iter().for_each(|t| self.close(t));
                self.push_terminals();
                self.chats.stop(id);
                if self.terminals.iter().any(|t| t.terminal.workspace == id) || self.chats.running().any(|w| w == id) {
                    if !self.deleting.contains(&(client, id)) {
                        self.deleting.push((client, id));
                    }
                    return Ok(());
                }
                let tracked = self.scripts.iter().position(|(s, _)| *s == id);
                match (&ws.worktree, &ws.phase) {
                    (_, Phase::Creating { .. }) => bail!("Workspace {} is still being created: wait for it to finish.", ws.label),
                    (_, Phase::Removing { .. }) => {}
                    _ if self.stopping.iter().any(|&(s, _)| s == id) => {}
                    _ if let Some(i) = tracked => {
                        let (_, pid) = self.scripts.remove(i);
                        self.stop(client, id, pid);
                    }
                    (_, Phase::SettingUp { pid, log }) if running(*pid, log) => self.stop(client, id, *pid),
                    (Some(wt), _) => {
                        let script = worktree::removal_script(wt, &std::env::current_exe()?);
                        self.start(id, wt, &script, Path::new("/"), fresh_log("remove", wt, "")?, |pid, log| Phase::Removing { pid, log })?;
                    }
                    (None, _) => workspaces::forget(id)?,
                }
            }
            ToServer::Hello { .. }
            | ToServer::Upgrade { .. }
            | ToServer::Spawn { .. }
            | ToServer::Run { .. }
            | ToServer::Resize { .. }
            | ToServer::Close { .. }
            | ToServer::Watch { .. }
            | ToServer::Seen { .. }
            | ToServer::Scroll { .. }
            | ToServer::Select { .. }
            | ToServer::ClearSelection { .. }
            | ToServer::Copy { .. }
            | ToServer::Chat { .. }
            | ToServer::Prompt { .. }
            | ToServer::Cancel { .. }
            | ToServer::Answer { .. }
            | ToServer::SetMode { .. }
            | ToServer::SetOption { .. }
            | ToServer::NewSession { .. }
            | ToServer::ChatSeen { .. }
            | ToServer::RetryChat { .. }
            | ToServer::Unqueue { .. }
            | ToServer::Comments { .. }
            | ToServer::WatchPull { .. } => {}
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
        let pid = scripts::run(script, dir, worktree::env(wt), &log)?.id() as i32;
        self.scripts.push((id, pid));
        workspaces::set_phase(id, phase(pid, log))
    }

    fn stop(&mut self, client: u64, id: u64, pid: i32) {
        self.stopping.push((id, pid));
        let tx = self.events.clone();
        std::thread::spawn(move || {
            stop(pid);
            let _ = tx.send(Event::Stopped(client, id));
        });
    }

    /// A server that died left its scripts running: decided like at start once they end.
    fn watch(&mut self) {
        if nested() {
            return;
        }
        let me = std::process::id() as i32;
        let ours = |pid: i32| pid == me || self.scripts.iter().chain(&self.stopping).any(|&(_, p)| p == pid);
        let orphans: Vec<(i32, PathBuf)> = workspaces::all()
            .into_iter()
            .filter_map(|w| match w.phase {
                Phase::SettingUp { pid, log } | Phase::Removing { pid, log } if !ours(pid) => Some((pid, log)),
                _ => None,
            })
            .collect();
        let left = orphans.iter().filter(|(pid, log)| running(*pid, log)).count();
        if left < orphans.len() {
            match workspaces::settle(|pid, log| ours(pid) || log.is_some_and(|log| running(pid, log))) {
                Ok(()) => eprintln!("decided {} script(s) a previous server started", orphans.len() - left),
                Err(e) => eprintln!("{e:#}"),
            }
            self.broadcast();
        }
        self.orphans = left;
    }

    /// Only the phase its own script set: a removal started meanwhile keeps its own.
    fn reap(&mut self) {
        let mut ended = Vec::new();
        self.scripts.retain(|&(id, pid)| match exited(pid) {
            None => true,
            Some(ok) => {
                ended.push((id, pid, ok));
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

    /// Returns only if the upgrade fails, with the server carrying on as it was.
    fn upgrade_to(&mut self, exe: &Path, rx: &Receiver<Event>) -> anyhow::Error {
        let old = match pipe() {
            Ok(wake) => std::mem::replace(&mut self.wake, wake),
            Err(e) => return e.into(),
        };
        let _ = File::from(old.1).write_all(b"x");
        let mut chats = self.chats.hand_over();
        let mut later = Vec::new();
        loop {
            let stopped = self.terminals.iter().all(|t| t.reader.as_ref().is_none_or(JoinHandle::is_finished)) && self.chats.finished();
            // A reader may be waiting for room in the channel: keep taking.
            let first = if stopped { None } else { rx.recv_timeout(Duration::from_millis(5)).ok() };
            for event in first.into_iter().chain(rx.try_iter().collect::<Vec<_>>()) {
                match event {
                    Event::Output(..) | Event::Eof(_) => self.handle(event),
                    other => later.push(other),
                }
            }
            if stopped {
                break;
            }
        }
        for i in 0..self.terminals.len() {
            if let Some(reader) = self.terminals[i].reader.take() {
                let _ = reader.join();
            }
            let bytes = pending(&self.terminals[i].terminal.pty.master);
            if !bytes.is_empty() {
                self.handle(Event::Output(self.terminals[i].terminal.id, bytes));
            }
        }
        drop(old.0);
        // An agent that exited before its handover has closed its pipes.
        chats.retain(|c| !later.iter().any(|e| matches!(e, Event::Chat(w, ChatEvent::Exited { .. }) if *w == c.workspace)));
        let Err(error) = self.hand_over(exe, &chats);
        for t in &mut self.terminals {
            t.reader = reader(t.terminal.id, &t.terminal.pty.master, self.wake.0.as_raw_fd(), self.events.clone()).ok();
        }
        let list = workspaces::load().unwrap_or_default();
        for chat in chats {
            self.chats.adopt(chat, &list);
        }
        for event in later {
            self.handle(event);
        }
        error
    }

    fn hand_over(&self, exe: &Path, chats: &[SavedChat]) -> Result<Infallible> {
        let mut terminals = Vec::new();
        for t in self.terminals.iter().filter(|t| t.exited.is_none()).map(|t| &t.terminal) {
            let buffer_file = buffer_file(t.id);
            write_private(&buffer_file, t.buffer())?;
            let (rows, cols) = t.size();
            let (master, pid) = (t.pty.master.as_raw_fd(), t.pty.pid);
            terminals.push(SavedTerminal { id: t.id, tag: t.tag.clone(), workspace: t.workspace, cwd: t.cwd.clone(), title: t.title.clone(), unread: t.unread, master, pid, rows, cols, buffer_file, modes: Some(t.modes()) });
        }
        let (lock, listener, scripts, next_terminal) = (self.lock.as_raw_fd(), self.listener, self.scripts.clone(), self.next_terminal);
        let saved = Resume { version: RESUME, lock, listener, scripts, next_terminal, terminals, chats: chats.to_vec(), comments: self.comments.clone().into_iter().collect() };
        let file = dir().join("upgrade.json");
        write_private(&file, &serde_json::to_vec(&saved)?)?;
        // A build that can't read it would lose track of the running scripts and terminals: check first.
        let mut check = Command::new(exe).args(["serve", "--check-resume"]).arg(&file).spawn()?;
        let started = Instant::now();
        let status = loop {
            if let Some(status) = check.try_wait()? {
                break status;
            }
            if started.elapsed() > Duration::from_secs(5) {
                let _ = check.kill();
                let _ = check.wait();
                bail!("{} did not answer", exe.display());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if !status.success() {
            bail!("{} can't take over these scripts and terminals ({status})", exe.display());
        }
        // Clients' sockets close with the exec, so they reconnect to the new build.
        let pipes = saved.chats.iter().flat_map(|c| [c.stdin, c.stdout]);
        let handed: Vec<RawFd> = saved.terminals.iter().map(|t| t.master).chain(pipes).chain([saved.lock, saved.listener]).collect();
        eprintln!("upgrading to {}", exe.display());
        let result = handed.iter().try_for_each(|&fd| set_cloexec(fd, false)).map(|()| Command::new(exe).args(["serve", "--resume"]).arg(&file).exec());
        for &fd in &handed {
            let _ = set_cloexec(fd, true);
        }
        let (Ok(error) | Err(error)) = result;
        Err(error.into())
    }

    fn spawn(&mut self, workspace: u64, rows: u16, cols: u16) -> Result<u32> {
        if self.deleting.iter().any(|&(_, w)| w == workspace) {
            bail!("the workspace is being deleted");
        }
        let ws = workspaces::all().into_iter().find(|w| w.id == workspace).with_context(|| format!("no workspace {workspace}"))?;
        let tag = format!("{}-{}", std::process::id(), self.next_terminal);
        let cwd = ws.root.clone();
        self.open(&ws, tag, cwd, rows, cols)
    }

    fn type_into(&mut self, client: u64, id: u32, bytes: Vec<u8>) {
        let Some(i) = self.terminals.iter().position(|t| t.terminal.id == id) else { return };
        let len = bytes.len();
        if !self.terminals[i].input.send(bytes) {
            eprintln!("terminal {id}: dropped {len} bytes of input it isn't reading");
            self.send(client, &ToClient::Error { message: "The terminal isn't reading its input: what you typed or pasted was dropped.".into() });
        }
        self.terminals[i].terminal.typed(Instant::now());
        if self.terminals[i].terminal.scroll_to_bottom() {
            self.frame(i, true);
        }
    }

    /// A shell that is not the terminal's foreground group is running something that would eat the command as input.
    fn run_command(&mut self, client: u64, workspace: u64, terminal: Option<u32>, command: &str, rows: u16, cols: u16) -> Result<u32> {
        let idle = terminal.filter(|&id| {
            self.terminals.iter().any(|t| {
                let (term, pty) = (&t.terminal, &t.terminal.pty);
                term.id == id && term.workspace == workspace && t.exited.is_none() && t.stopping.is_none() && pty.foreground() == Some(pty.pid)
            })
        });
        let id = match idle {
            Some(id) => id,
            None => self.spawn(workspace, rows, cols)?,
        };
        // shortcut: a new terminal's shell types a multi-line command line by line, wait for its first prompt to paste it whole.
        let bracketed = self.live(id).is_some_and(|t| t.terminal.bracketed_paste());
        self.type_into(client, id, keystrokes(command, bracketed));
        self.push_terminals();
        Ok(id)
    }

    /// `tag` is what the apps know the terminal by; `PULPO_DESKTOP_TAB` always names this server's pid and the terminal's id.
    fn open(&mut self, ws: &Workspace, tag: String, cwd: PathBuf, rows: u16, cols: u16) -> Result<u32> {
        let (id, (rows, cols)) = (self.next_terminal, terminal::clamp(rows, cols));
        let env = terminal_env(ws, &format!("{}-{id}", std::process::id()));
        let shell = env.iter().find(|(k, _)| k == "SHELL").map_or_else(|| "/bin/zsh".to_string(), |(_, v)| v.clone());
        let inherited: Vec<String> = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok()).filter(|k| !env.iter().any(|(e, _)| e == k)).collect();
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let unset: Vec<&str> = inherited.iter().map(String::as_str).collect();
        let pty = pty::spawn(&shell, &["-l".into()], &cwd, &env, &unset, (rows, cols))?;
        self.add(Terminal::new(id, tag, ws.id, cwd, pty, rows, cols))?;
        self.next_terminal += 1;
        Ok(id)
    }

    fn reopen(&mut self) {
        let Ok(bytes) = fs::read(reopen_file()) else { return };
        let saved: Vec<Reopen> = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            eprintln!("reading the terminals to reopen: {e}");
            Vec::new()
        });
        let list = workspaces::all();
        for r in saved {
            let Some(ws) = list.iter().find(|w| w.id == r.workspace && w.root.is_dir()) else { continue };
            let cwd = if r.cwd.is_dir() { r.cwd } else { ws.root.clone() };
            if let Err(e) = self.open(ws, r.tag, cwd, r.rows, r.cols) {
                eprintln!("could not reopen a terminal: {e:#}");
            }
        }
        self.persist();
    }

    fn persist(&mut self) {
        let kept: Vec<Reopen> = self
            .terminals
            .iter()
            .filter(|t| t.exited.is_none() && t.stopping.is_none())
            .map(|t| {
                let t = &t.terminal;
                let (rows, cols) = t.size();
                Reopen { tag: t.tag.clone(), workspace: t.workspace, cwd: t.cwd.clone(), rows, cols }
            })
            .collect();
        if kept == self.kept {
            return;
        }
        let (file, tmp) = (reopen_file(), dir().join("terminals.json.tmp"));
        match serde_json::to_vec(&kept).map_err(io::Error::from).and_then(|json| write_private(&tmp, &json)).and_then(|()| fs::rename(&tmp, &file)) {
            Ok(()) => self.kept = kept,
            Err(e) => eprintln!("saving the terminals to reopen: {e}"),
        }
    }

    fn add(&mut self, terminal: Terminal) -> io::Result<()> {
        let master = &terminal.pty.master;
        let (input, reader) = (writer(master)?, reader(terminal.id, master, self.wake.0.as_raw_fd(), self.events.clone())?);
        self.terminals.push(Live { terminal, input, reader: Some(reader), dirty: false, framed: Instant::now(), eof: false, exited: None, stopping: None });
        Ok(())
    }

    /// A shell already reaped has nothing left to stop, and its pid may be someone else's by now.
    fn close(&mut self, id: u32) {
        let Some(i) = self.terminals.iter().position(|t| t.terminal.id == id) else { return };
        let t = &mut self.terminals[i];
        if t.terminal.pty.exited() {
            self.terminals.remove(i);
        } else {
            t.stopping.get_or_insert_with(|| Stopping::new(&t.terminal.pty));
        }
    }

    fn live(&mut self, id: u32) -> Option<&mut Live> {
        self.terminals.iter_mut().find(|t| t.terminal.id == id)
    }

    fn watched(&self, id: u32) -> bool {
        self.clients.iter().any(|c| c.watching.contains(&id))
    }

    /// Scrolling and selecting change what every watcher sees, and neither shows up in the emulator's damage.
    fn edit_screen(&mut self, id: u32, edit: impl FnOnce(&mut Terminal)) {
        if let Some(i) = self.terminals.iter().position(|t| t.terminal.id == id) {
            edit(&mut self.terminals[i].terminal);
            self.frame(i, true);
        }
    }

    fn watch_screens(&mut self, client: u64, ids: Vec<u32>) {
        let Some(c) = self.clients.iter_mut().find(|c| c.id == client) else { return };
        let new: Vec<u32> = ids.iter().copied().filter(|id| !c.watching.contains(id)).collect();
        c.watching = ids;
        for id in new {
            if let Some(i) = self.terminals.iter().position(|t| t.terminal.id == id) {
                self.frame(i, true);
            }
        }
    }

    fn next_frame(&self) -> Option<Duration> {
        self.terminals.iter().filter(|t| t.dirty && self.watched(t.terminal.id)).map(|t| FRAME.saturating_sub(t.framed.elapsed())).min()
    }

    fn frames(&mut self) {
        for i in 0..self.terminals.len() {
            let t = &self.terminals[i];
            if t.dirty && t.framed.elapsed() >= FRAME && self.watched(t.terminal.id) {
                self.frame(i, false);
            }
        }
    }

    /// To every app watching it: a full frame resets the damage the others would otherwise miss.
    fn frame(&mut self, i: usize, full: bool) {
        let t = &mut self.terminals[i];
        let id = t.terminal.id;
        // shortcut: JSON frames grow large under heavy output, move to a compact binary encoding if profiling shows the need.
        let json = serde_json::to_vec(&screen::screen(t.terminal.term_mut(), full)).expect("screens always serialize");
        (t.dirty, t.framed) = (false, Instant::now());
        self.to_watchers(id, proto::output(id, &json));
    }

    fn to_watchers(&mut self, id: u32, frame: Vec<u8>) {
        for c in (0..self.clients.len()).rev() {
            if self.clients[c].watching.contains(&id) {
                self.deliver(c, frame.clone());
            }
        }
    }

    /// Waits on the shell, not only for EOF: a background job can keep the terminal open after its shell exits.
    fn reap_terminals(&mut self) {
        self.terminals.retain_mut(|t| {
            if let Some(stopping) = &mut t.stopping
                && !stopping.advance(&mut t.terminal.pty)
            {
                t.stopping = None;
            }
            if t.exited.is_none() && t.terminal.pty.exited() {
                t.exited = Some(Instant::now());
            }
            t.stopping.is_some() || t.exited.is_none_or(|at| !t.eof && at.elapsed() < Duration::from_secs(1))
        });
        self.push_terminals();
        let ready: Vec<(u64, u64)> =
            self.deleting.extract_if(.., |(_, ws)| !self.terminals.iter().any(|t| t.terminal.workspace == *ws) && !self.chats.running().any(|w| w == *ws)).collect();
        for (client, id) in ready {
            self.request(client, ToServer::Delete { id });
        }
    }

    fn push_terminals(&mut self) {
        self.persist();
        let list: Vec<TermInfo> = self.terminals.iter().map(Live::info).collect();
        if list != self.sent {
            self.sent = list.clone();
            self.send_all(proto::encode(&ToClient::Terminals { list }));
        }
    }

    fn push_chats(&mut self) {
        for (workspace, entry) in self.chats.drain() {
            let frame = proto::encode(&ToClient::ChatEntry { workspace, entry });
            for i in (0..self.clients.len()).rev() {
                if self.clients[i].showing == Some(workspace) {
                    self.deliver(i, frame.clone());
                }
            }
        }
        let upgrade_waiting = self.upgrade_waiting();
        if let Some(list) = self.chats.changed(upgrade_waiting) {
            self.send_all(proto::encode(&ToClient::Chats { list, upgrade_waiting }));
        }
    }

    fn ask_gh(&mut self) {
        let now = Instant::now();
        for ws in workspaces::all().into_iter().filter(|w| w.phase == Phase::Ready) {
            let schedule = self.polls.entry(ws.id).or_default();
            if schedule.due(now) {
                schedule.ask();
                let _ = self.jobs.send((ws.id, ws.root, schedule.done.clone(), self.store.known(ws.id)));
            }
        }
    }

    /// Feedback a chat can't take yet stays new for the next poll.
    fn pulled(&mut self, workspace: u64, branch: Option<String>, answer: Option<Result<Option<Pull>, String>>) {
        let Some(schedule) = self.polls.get_mut(&workspace) else { return };
        let Some(answer) = answer else { return schedule.polled(Instant::now(), self.poll, false, true) };
        let pull = match answer {
            Ok(pull) => pull,
            Err(e) => {
                eprintln!("the pull request of workspace {workspace}: {e}");
                return schedule.polled(Instant::now(), self.poll, true, false);
            }
        };
        schedule.done = pull.as_ref().filter(|p| matches!(p.info.state, PullState::Merged | PullState::Closed)).and(branch);
        let watching = !self.store.off.contains(&workspace);
        let info = pull.as_ref().map(|p| PullInfo { workspace, watching, ..p.info.clone() });
        let old = self.pulls.iter().position(|p| p.workspace == workspace);
        let same = old.map(|i| &self.pulls[i]) == info.as_ref();
        schedule.polled(Instant::now(), self.poll, false, same);
        if !same {
            if let Some(i) = old {
                self.pulls.remove(i);
            }
            self.pulls.extend(info);
            self.push_pulls();
        }
        let Some(pull) = pull else { return };
        let Some(new) = self.store.fresh(workspace, &pull.info.url, &pull.items) else { return self.store.save() };
        if new.is_empty() {
            return;
        }
        if watching {
            let text = pulls::message(pull.info.number, &pull.info.url, &new);
            if !self.chats.accepts(workspace) || self.chats.request(ToServer::Prompt { workspace, text, images: vec![], files: vec![] }).is_err() {
                return;
            }
        }
        self.store.mark(workspace, &new);
        self.store.save();
    }

    fn push_pulls(&mut self) {
        self.send_all(proto::encode(&ToClient::Pulls { list: self.pulls.clone() }));
    }

    fn upgrade_waiting(&self) -> u32 {
        self.upgrade.as_ref().map_or(0, |_| self.chats.busy())
    }

    fn broadcast(&mut self) {
        let read = workspaces::load();
        if let Ok(list) = &read {
            self.chats.sync(list);
            let listed = |id: u64| list.iter().any(|w| w.id == id);
            self.comments.retain(|id, _| listed(*id));
            self.polls.retain(|id, _| listed(*id));
            if self.store.retain(listed) {
                self.store.save();
            }
            let before = self.pulls.len();
            self.pulls.retain(|p| listed(p.workspace));
            if self.pulls.len() < before {
                self.push_pulls();
            }
        }
        self.send_all(proto::encode(&ToClient::Workspaces { list: read.unwrap_or_default() }));
    }

    fn send_all(&mut self, frame: Vec<u8>) {
        for i in (0..self.clients.len()).rev() {
            self.deliver(i, frame.clone());
        }
    }

    fn connect(&mut self, stream: UnixStream) {
        let (Ok(mut reader), Ok(mut writer)) = (stream.try_clone(), stream.try_clone()) else { return };
        let id = self.next_client;
        self.next_client += 1;
        let (frames, queue) = mpsc::sync_channel::<Vec<u8>>(BACKLOG);
        let queued = Arc::new(AtomicUsize::new(0));
        let written = queued.clone();
        std::thread::spawn(move || {
            for frame in queue {
                if writer.write_all(&frame).is_err() {
                    return;
                }
                written.fetch_sub(frame.len(), Ordering::Relaxed);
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
        self.clients.push(Client { id, frames, stream, queued, watching: Vec::new(), showing: None });
    }

    fn send(&mut self, client: u64, message: &ToClient) {
        if let Some(i) = self.clients.iter().position(|c| c.id == client) {
            self.deliver(i, proto::encode(message));
        }
    }

    /// An app too slow to keep up is dropped rather than holding up the server; it reconnects.
    fn deliver(&mut self, i: usize, frame: Vec<u8>) {
        let client = &self.clients[i];
        if client.queued.fetch_add(frame.len(), Ordering::Relaxed) + frame.len() > BACKLOG_BYTES || client.frames.try_send(frame).is_err() {
            let client = self.clients.remove(i);
            let _ = client.stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Agents get it too: what they start, a development build included, must see it runs in one of our terminals.
pub(crate) fn terminal_env(ws: &Workspace, tab: &str) -> Vec<(String, String)> {
    let mut env = scripts::env(ws.worktree.as_ref().map(worktree::env).unwrap_or_default());
    // Don't let programs assume the features of the terminal the server was started from.
    env.retain(|(k, _)| !k.starts_with("TERM_PROGRAM"));
    env.extend([("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("PULPO_DESKTOP_TAB", tab)].map(|(k, v)| (k.to_string(), v.to_string())));
    env
}

/// The whole group, TERM first so Compose and git can clean up, then KILL for what's left.
pub(crate) fn stop(pid: i32) {
    unsafe { libc::kill(-pid, libc::SIGTERM) };
    let grace = Instant::now() + Duration::from_secs(2);
    while exited(pid).is_none() && Instant::now() < grace {
        std::thread::sleep(Duration::from_millis(50));
    }
    unsafe { libc::kill(-pid, libc::SIGKILL) };
    unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
}

fn reader(id: u32, master: &File, wake: RawFd, tx: SyncSender<Event>) -> io::Result<JoinHandle<()>> {
    let mut master = master.try_clone()?;
    Ok(std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        while readable(master.as_raw_fd(), wake) {
            match master.read(&mut buf) {
                Ok(n @ 1..) if tx.send(Event::Output(id, buf[..n].to_vec())).is_ok() => {}
                _ => {
                    let _ = tx.send(Event::Eof(id));
                    return;
                }
            }
        }
    }))
}

/// What the program wrote that its stopped reader didn't take; past a bound, the rest waits in the terminal for the next reader.
fn pending(mut master: &File) -> Vec<u8> {
    let (mut bytes, mut buf) = (Vec::new(), [0u8; 16 * 1024]);
    while bytes.len() < 1 << 20 && ready(master.as_raw_fd()) {
        match master.read(&mut buf) {
            Ok(n @ 1..) => bytes.extend_from_slice(&buf[..n]),
            _ => break,
        }
    }
    bytes
}

/// Without waiting; `O_NONBLOCK` would be shared with the writer's copy of the fd.
fn ready(fd: RawFd) -> bool {
    let mut set: libc::fd_set = unsafe { std::mem::zeroed() };
    let mut now = libc::timeval { tv_sec: 0, tv_usec: 0 };
    unsafe {
        libc::FD_ZERO(&mut set);
        libc::FD_SET(fd, &mut set);
        libc::select(fd + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut now) > 0
    }
}

fn writer(master: &File) -> io::Result<Input> {
    let mut master = master.try_clone()?;
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(INPUT);
    let queued = Arc::new(AtomicUsize::new(0));
    let written = queued.clone();
    std::thread::spawn(move || {
        for bytes in rx {
            if master.write_all(&bytes).is_err() {
                return;
            }
            written.fetch_sub(bytes.len(), Ordering::Relaxed);
        }
    });
    Ok(Input { tx, queued })
}

/// `select`, because macOS doesn't support `poll` or kqueue on terminals.
fn readable(fd: RawFd, wake: RawFd) -> bool {
    loop {
        let mut set: libc::fd_set = unsafe { std::mem::zeroed() };
        unsafe {
            libc::FD_ZERO(&mut set);
            libc::FD_SET(fd, &mut set);
            libc::FD_SET(wake, &mut set);
        }
        let n = unsafe { libc::select(fd.max(wake) + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
        if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return n > 0 && !unsafe { libc::FD_ISSET(wake, &set) };
    }
}

fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    set_cloexec(read.as_raw_fd(), true)?;
    set_cloexec(write.as_raw_fd(), true)?;
    Ok((read, write))
}

fn alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Pids get reused: only a group leader that started by the time its log was last written is the script.
fn running(pid: i32, log: &Path) -> bool {
    let Ok(written) = fs::metadata(log).and_then(|m| m.modified()) else { return false };
    pid == unsafe { libc::getpgid(pid) } && started(pid).is_some_and(|t| t <= written + Duration::from_secs(2))
}

fn started(pid: i32) -> Option<SystemTime> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    (n == size).then(|| UNIX_EPOCH + Duration::from_secs(info.pbi_start_tvsec) + Duration::from_micros(info.pbi_start_tvusec))
}

/// Whether it succeeded, once it has ended; a previous server's script isn't a child to wait for.
fn exited(pid: i32) -> Option<bool> {
    let mut status = 0;
    match unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } {
        0 => None,
        p if p == pid => Some(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0),
        _ if alive(pid) => None,
        _ => Some(false),
    }
}

fn set_cloexec(fd: RawFd, on: bool) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    let flags = if on { flags | libc::FD_CLOEXEC } else { flags & !libc::FD_CLOEXEC };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn reopen_file() -> PathBuf {
    dir().join("terminals.json")
}

fn buffer_file(id: u32) -> PathBuf {
    dir().join(format!("terminal-{id}.buffer"))
}

fn remove_buffer_files() {
    for entry in fs::read_dir(dir()).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("terminal-") && name.ends_with(".buffer") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

pub(crate) fn write_private(file: &Path, bytes: &[u8]) -> io::Result<()> {
    fs::write(file, bytes)?;
    fs::set_permissions(file, fs::Permissions::from_mode(0o600))
}

fn fresh_log(kind: &str, wt: &Worktree, text: &str) -> std::io::Result<PathBuf> {
    let log = scripts::log_path(kind, &wt.project);
    fs::create_dir_all(log.parent().expect("in the logs folder"))?;
    fs::write(&log, text)?;
    Ok(log)
}

fn keystrokes(command: &str, bracketed: bool) -> Vec<u8> {
    let command: String = command.chars().filter(|&c| !c.is_control() || c == '\n' || c == '\t').collect();
    let command = command.trim_end_matches('\n');
    let (open, close) = if bracketed && command.contains('\n') { ("\x1b[200~", "\x1b[201~") } else { ("", "") };
    format!("{open}{command}{close}\r").into_bytes()
}

pub fn built(exe: &Path) -> u64 {
    fs::metadata(exe)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_multi_line_command_is_one_paste_where_the_shell_takes_pastes() {
        assert_eq!(keystrokes("a\nb\n", true), b"\x1b[200~a\nb\x1b[201~\r");
        assert_eq!(keystrokes("a\nb", false), b"a\nb\r");
        assert_eq!(keystrokes("ls\n", true), b"ls\r");
        assert_eq!(keystrokes("a\x1b[201~\rb\n c", true), b"\x1b[200~a[201~b\n c\x1b[201~\r");
        assert_eq!(keystrokes("a\x7fb\u{9b}c", false), b"abc\r");
    }

    #[test]
    fn refuses_a_socket_path_too_long() {
        paths::use_test_root(&crate::scratch("long-socket").join("a".repeat(100)));
        let error = format!("{:#}", serve(&[]).unwrap_err());
        assert!(error.contains("too long"), "{error}");
    }

    #[test]
    fn a_creation_that_panics_still_ends_and_drops_its_reservation() {
        let s = crate::worktree::tests::Scratch::new("creation-panics");
        let repo = s.join("shop");
        let ws = workspaces::add_folder(&repo).unwrap();
        let (tx, rx) = mpsc::sync_channel(1);
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut creation = Creation { tx, client: 7, reserved: None, made: None };
            creation.reserved = Some(ws.id);
            panic!("boom");
        }));
        assert!(caught.is_err());
        assert!(matches!(rx.try_recv(), Ok(Event::Made(7, Err(message))) if message.contains("stopped")));
        assert!(workspaces::all().is_empty());
    }

    fn sleep(leader: bool) -> std::process::Child {
        let mut sleep = Command::new("sleep");
        sleep.arg("30");
        if leader {
            sleep.process_group(0);
        }
        sleep.spawn().unwrap()
    }

    fn end(mut child: std::process::Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn takes_a_pid_for_its_script_only_while_it_leads_a_group_that_started_by_the_log() {
        let log = crate::scratch("running").join("setup.log");
        fs::write(&log, "").unwrap();
        let (script, stranger) = (sleep(true), sleep(false));
        let (pid, other) = (script.id() as i32, stranger.id() as i32);
        let fresh = (running(pid, &log), running(other, &log));
        File::options().write(true).open(&log).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        let older = running(pid, &log);
        end(script);
        end(stranger);
        assert_eq!((fresh, older), ((true, false), false));
        assert!(!running(pid, &log));
    }

    #[test]
    fn at_start_a_creation_or_a_reused_pid_has_ended() {
        let s = crate::worktree::tests::Scratch::new("settle-at-start");
        let repo = s.join("shop");
        let log = s.join("ok.log");
        fs::write(&log, "✓ shop-one is ready\n").unwrap();
        let stranger = sleep(false);
        let (creating, reused) = (workspaces::add_folder(&repo).unwrap().id, workspaces::add_folder(&repo).unwrap().id);
        workspaces::set_phase(creating, Phase::Creating { pid: std::process::id() as i32 }).unwrap();
        workspaces::set_phase(reused, Phase::SettingUp { pid: stranger.id() as i32, log }).unwrap();
        let settled = settle_at_start();
        end(stranger);
        settled.unwrap();
        let list: Vec<(u64, Phase)> = workspaces::all().into_iter().map(|w| (w.id, w.phase)).collect();
        assert_eq!(list, [(reused, Phase::Ready)]);
    }

    #[test]
    fn input_to_a_program_that_doesnt_read_stops_at_the_budget() {
        let (read, write) = pipe().unwrap();
        let input = writer(&File::from(write)).unwrap();
        let taken = (0..9).filter(|_| input.send(vec![b'x'; 1 << 20])).count();
        drop(read);
        assert_eq!(taken, 8);
    }

    #[test]
    fn checks_a_resume_it_can_read() {
        let file = crate::scratch("check-resume").join("upgrade.json");
        let check = |text: &str| {
            fs::write(&file, text).unwrap();
            serve(&["--check-resume".into(), file.display().to_string()])
        };
        check(r#"{"version":1,"lock":3,"listener":4,"scripts":[[1,42]]}"#).unwrap();
        assert!(format!("{:#}", check(r#"{"version":4,"lock":3,"listener":4,"scripts":[]}"#).unwrap_err()).contains("newer"));
        assert!(check("{").is_err());
    }
}
