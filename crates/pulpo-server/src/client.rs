use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::proto::{self, Frame, ToClient, ToServer};
use crate::screen::Screen;
use crate::server;

pub enum Event {
    Message(ToClient),
    Screen(u32, Screen),
    Gone,
}

/// Failed writes are dropped: the reader notices the server is gone.
#[derive(Clone)]
pub struct Link(Sink);

#[derive(Clone)]
enum Sink {
    Socket(Arc<Mutex<UnixStream>>),
    #[cfg(feature = "test-support")]
    Recorder(Arc<Mutex<Vec<ToServer>>>, Arc<Mutex<Vec<(u32, Vec<u8>)>>>),
}

impl Link {
    pub fn send(&self, message: &ToServer) {
        match &self.0 {
            Sink::Socket(stream) => {
                if let Ok(mut stream) = stream.lock() {
                    let _ = stream.write_all(&proto::encode(message));
                }
            }
            #[cfg(feature = "test-support")]
            Sink::Recorder(sent, _) => sent.lock().unwrap().push(message.clone()),
        }
    }

    pub fn input(&self, id: u32, bytes: &[u8]) {
        match &self.0 {
            Sink::Socket(stream) => {
                if let Ok(mut stream) = stream.lock() {
                    let _ = stream.write_all(&proto::input(id, bytes));
                }
            }
            #[cfg(feature = "test-support")]
            Sink::Recorder(_, typed) => typed.lock().unwrap().push((id, bytes.to_vec())),
        }
    }
}

#[cfg(feature = "test-support")]
pub fn recorder() -> (Link, Arc<Mutex<Vec<ToServer>>>) {
    let (link, sent, _) = recorder_with_input();
    (link, sent)
}

#[cfg(feature = "test-support")]
pub fn recorder_with_input() -> (Link, Arc<Mutex<Vec<ToServer>>>, Arc<Mutex<Vec<(u32, Vec<u8>)>>>) {
    let (sent, typed) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    (Link(Sink::Recorder(sent.clone(), typed.clone())), sent, typed)
}

pub fn connect(on_event: impl Fn(Event) + Send + 'static) -> Result<Link> {
    let path = server::socket();
    let stream = match UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(_) => {
            start()?;
            let mut tries = 0;
            loop {
                std::thread::sleep(Duration::from_millis(50));
                match UnixStream::connect(&path) {
                    Ok(stream) => break stream,
                    Err(e) if tries == 100 => {
                        let log = server::dir().join("log");
                        return Err(e).with_context(|| format!("the Pulpo app server didn't start; see {}", log.display()));
                    }
                    Err(_) => tries += 1,
                }
            }
        }
    };
    let link = Link(Sink::Socket(Arc::new(Mutex::new(stream.try_clone()?))));
    link.send(&ToServer::Hello { protocol: proto::PROTOCOL });
    let mut reader = stream;
    std::thread::spawn(move || {
        while let Ok(frame) = proto::read_frame(&mut reader) {
            let event = match frame {
                Frame::Json(json) => serde_json::from_slice(&json).ok().map(Event::Message),
                Frame::Output(id, json) => serde_json::from_slice(&json).ok().map(|screen| Event::Screen(id, screen)),
                Frame::Input(..) => None,
            };
            if let Some(event) = event {
                on_event(event);
            }
        }
        on_event(Event::Gone);
    });
    Ok(link)
}

/// Its own session, no terminal, so it keeps running after the app quits.
fn start() -> Result<()> {
    let dir = server::dir();
    fs::create_dir_all(&dir)?;
    let log = OpenOptions::new().create(true).append(true).open(dir.join("log"))?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("serve").current_dir("/").stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    cmd.spawn().context("starting the Pulpo app server")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths;
    use std::sync::mpsc;

    #[test]
    fn says_hello_and_hears_the_workspaces() {
        let root = crate::scratch("client");
        let shell = root.join("login-shell");
        fs::write(&shell, "#!/bin/sh\nexec /bin/sh -c \"$4\"\n").unwrap();
        fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        crate::scripts::use_login_shell(&shell);
        let server_root = root.clone();
        std::thread::spawn(move || {
            paths::use_test_root(&server_root);
            server::serve(&[])
        });
        paths::use_test_root(&root);
        // Not before it listens: connect would start this test binary as the server.
        while UnixStream::connect(server::socket()).is_err() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let (tx, rx) = mpsc::channel();
        let _link = connect(move |event| {
            if let Event::Message(message) = event {
                let _ = tx.send(message);
            }
        })
        .unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ToClient::Hello { protocol: proto::PROTOCOL, .. }));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), ToClient::Workspaces { list: vec![] });
    }
}
