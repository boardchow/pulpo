use std::fs::{self, File};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::paths;
use crate::proto::{self, Frame, ToClient, ToServer};
use crate::workspaces;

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
            if !self.clients.is_empty() {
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
            other => eprintln!("not handled yet: {other:?}"),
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
