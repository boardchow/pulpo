use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{ByteStreams, Client, Error, is_incoming_transport_closed};
use smol::Unblock;
use smol::channel::{Receiver, Sender};
use smol::future::{self, FutureExt};

use crate::agents::Agent;
use crate::transcript::Entry;
use crate::{acp, scripts, server};

pub enum Command {
    Prompt(Vec<acp::ContentBlock>),
    Cancel,
    Answer { request: u64, option: Option<String> },
    SetMode(String),
    SetOption { option: String, value: String },
    Stop,
}

pub enum Start {
    New,
    Load(String),
    Resume(String),
    Adopt { session: String },
}

#[derive(Debug)]
pub enum ChatEvent {
    Ready { session: String, read_only: bool, modes: Option<acp::SessionModeState>, options: Vec<acp::SessionConfigOption> },
    Entry(Entry),
    Info(acp::SessionUpdate),
    Exited { error: Option<String> },
}

pub struct Chat {
    pub pid: i32,
    pub stdin: RawFd,
    pub stdout: RawFd,
    commands: Sender<Command>,
}

type Emit = Arc<dyn Fn(ChatEvent) + Send + Sync>;
type Waiting = Arc<Mutex<HashMap<u64, Responder<acp::RequestPermissionResponse>>>>;

enum Step {
    Turn(Result<acp::PromptResponse, Error>),
    Command(Option<Command>),
    Closed,
}

static REQUESTS: AtomicU64 = AtomicU64::new(1);

impl Chat {
    pub fn spawn(
        agent: &Agent,
        cwd: &Path,
        env: Vec<(String, String)>,
        log: &Path,
        start: Start,
        events: impl Fn(ChatEvent) + Send + 'static,
    ) -> io::Result<Chat> {
        let restore = match start {
            Start::New => None,
            Start::Load(id) => Some((id, false)),
            Start::Resume(id) => Some((id, true)),
            Start::Adopt { .. } => return Err(io::Error::other("a running agent can't be adopted yet")),
        };
        let mut child = std::process::Command::new(&agent.command)
            .args(&agent.args)
            .current_dir(cwd)
            .env_clear()
            .envs(scripts::env(env))
            .envs(&agent.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::options().create(true).append(true).open(log)?)
            .process_group(0)
            .spawn()?;
        let (stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (commands, rx) = smol::channel::unbounded();
        let chat = Chat { pid: child.id() as i32, stdin: stdin.as_raw_fd(), stdout: stdout.as_raw_fd(), commands };
        let (pid, cwd, log) = (chat.pid, cwd.to_path_buf(), log.to_path_buf());
        let events = Mutex::new(events);
        let emit: Emit = Arc::new(move |event| (events.lock().unwrap())(event));
        std::thread::spawn(move || {
            let transport = ByteStreams::new(Unblock::new(stdin), Unblock::new(stdout));
            let outcome = smol::block_on(connect(transport, cwd, restore, &rx, emit.clone()));
            let stopped = matches!(outcome, Ok(true)) || std::iter::from_fn(|| rx.try_recv().ok()).any(|c| matches!(c, Command::Stop));
            drop(rx);
            server::stop(pid);
            let tail = tail(&log);
            let error = match outcome {
                _ if stopped => None,
                Err(e) if !is_incoming_transport_closed(&e) => Some(format!("{e}\n{tail}").trim_end().to_string()),
                _ if tail.is_empty() => Some("the agent exited".into()),
                _ => Some(tail),
            };
            emit(ChatEvent::Exited { error });
        });
        Ok(chat)
    }

    pub fn send(&self, command: Command) {
        let stop = matches!(command, Command::Stop);
        if self.commands.try_send(command).is_ok() && stop {
            unsafe { libc::kill(-self.pid, libc::SIGTERM) };
        }
    }
}

async fn connect(
    transport: ByteStreams<Unblock<std::process::ChildStdin>, Unblock<std::process::ChildStdout>>,
    cwd: PathBuf,
    restore: Option<(String, bool)>,
    commands: &Receiver<Command>,
    emit: Emit,
) -> Result<bool, Error> {
    let waiting = Waiting::default();
    let replaying = Arc::new(AtomicBool::new(false));
    Client
        .v1()
        .on_receive_notification(
            {
                let (emit, replaying) = (emit.clone(), replaying.clone());
                async move |notification: acp::SessionNotification, _cx| {
                    use acp::SessionUpdate as U;
                    match notification.update {
                        info @ (U::AvailableCommandsUpdate(_) | U::CurrentModeUpdate(_) | U::ConfigOptionUpdate(_)) => emit(ChatEvent::Info(info)),
                        _ if replaying.load(Ordering::SeqCst) => {}
                        update => emit(ChatEvent::Entry(Entry::Update { update })),
                    }
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            {
                let (emit, waiting) = (emit.clone(), waiting.clone());
                async move |request: acp::RequestPermissionRequest, responder, _cx| {
                    let id = REQUESTS.fetch_add(1, Ordering::Relaxed);
                    waiting.lock().unwrap().insert(id, responder);
                    emit(ChatEvent::Entry(Entry::Permission { request: id, tool_call: request.tool_call, options: request.options }));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(transport, async |cx| run(cx, cwd, restore, commands, &emit, &waiting, &replaying).await)
        .await
}

/// Whether it ended on `Stop`, not on the agent closing its output.
async fn run(
    cx: ConnectionTo<agent_client_protocol::Agent>,
    cwd: PathBuf,
    restore: Option<(String, bool)>,
    commands: &Receiver<Command>,
    emit: &Emit,
    waiting: &Waiting,
    replaying: &AtomicBool,
) -> Result<bool, Error> {
    let caps = cx.send_request(acp::InitializeRequest::new(ProtocolVersion::V1)).block_task().await?.agent_capabilities;
    let (session, read_only, modes, options) = match restore {
        None => {
            let new = cx.send_request(acp::NewSessionRequest::new(&cwd)).block_task().await?;
            (new.session_id.to_string(), false, new.modes, new.config_options)
        }
        Some((id, prefer_resume)) if caps.session_capabilities.resume.is_some() && (prefer_resume || !caps.load_session) => {
            let resumed = cx.send_request(acp::ResumeSessionRequest::new(id.clone(), &cwd)).block_task().await?;
            (id, false, resumed.modes, resumed.config_options)
        }
        Some((id, _)) if caps.load_session => {
            replaying.store(true, Ordering::SeqCst);
            let loaded = cx.send_request(acp::LoadSessionRequest::new(id.clone(), &cwd)).block_task().await;
            replaying.store(false, Ordering::SeqCst);
            let loaded = loaded?;
            (id, false, loaded.modes, loaded.config_options)
        }
        Some((id, _)) => (id, true, None, None),
    };
    emit(ChatEvent::Ready { session: session.clone(), read_only, modes, options: options.unwrap_or_default() });
    // shortcut: a Prompt during a turn drops it without Ended, queue here if the server stops queuing.
    let mut turn: Option<future::Boxed<Result<acp::PromptResponse, Error>>> = None;
    loop {
        let step = async {
            match turn.as_mut() {
                Some(turn) => Step::Turn(turn.await),
                None => future::pending().await,
            }
        }
        .or(async { Step::Command(commands.recv().await.ok()) })
        .or(async {
            cx.incoming_closed().await;
            Step::Closed
        })
        .await;
        match step {
            Step::Turn(result) => {
                turn = None;
                drop_waiting(waiting, emit);
                let (stop_reason, error) = match result {
                    Ok(response) => (Some(response.stop_reason), None),
                    Err(e) => (None, Some(e.to_string())),
                };
                emit(ChatEvent::Entry(Entry::Ended { stop_reason, error }));
            }
            Step::Closed => return Ok(false),
            Step::Command(None | Some(Command::Stop)) => return Ok(true),
            Step::Command(Some(Command::Prompt(prompt))) => {
                turn = Some(cx.send_request(acp::PromptRequest::new(session.clone(), prompt)).block_task().boxed());
            }
            Step::Command(Some(Command::Cancel)) => {
                let _ = cx.send_notification(acp::CancelNotification::new(session.clone()));
                drop_waiting(waiting, emit);
            }
            Step::Command(Some(Command::Answer { request, option })) => {
                let Some(responder) = waiting.lock().unwrap().remove(&request) else { continue };
                let outcome = match &option {
                    Some(id) => acp::RequestPermissionOutcome::Selected(acp::SelectedPermissionOutcome::new(id.clone())),
                    None => acp::RequestPermissionOutcome::Cancelled,
                };
                let _ = responder.respond(acp::RequestPermissionResponse::new(outcome));
                emit(ChatEvent::Entry(Entry::Answered { request, option }));
            }
            // shortcut: a refused mode or option only reaches the server log, show it in the chat if agents refuse in practice.
            Step::Command(Some(Command::SetMode(mode))) => {
                let (sent, emit) = (cx.send_request(acp::SetSessionModeRequest::new(session.clone(), mode.clone())), emit.clone());
                let _ = cx.spawn(async move {
                    match sent.block_task().await {
                        Ok(_) => emit(ChatEvent::Info(acp::SessionUpdate::CurrentModeUpdate(acp::CurrentModeUpdate::new(mode)))),
                        Err(e) => eprintln!("the agent refused mode {mode}: {e}"),
                    }
                    Ok(())
                });
            }
            Step::Command(Some(Command::SetOption { option, value })) => {
                let value = acp::SessionConfigValueId::new(value);
                let (sent, emit) = (cx.send_request(acp::SetSessionConfigOptionRequest::new(session.clone(), option, value)), emit.clone());
                let _ = cx.spawn(async move {
                    match sent.block_task().await {
                        Ok(set) => emit(ChatEvent::Info(acp::SessionUpdate::ConfigOptionUpdate(acp::ConfigOptionUpdate::new(set.config_options)))),
                        Err(e) => eprintln!("the agent refused an option: {e}"),
                    }
                    Ok(())
                });
            }
        }
    }
}

fn drop_waiting(waiting: &Waiting, emit: &Emit) {
    for (request, responder) in waiting.lock().unwrap().drain() {
        let _ = responder.respond(acp::RequestPermissionResponse::new(acp::RequestPermissionOutcome::Cancelled));
        emit(ChatEvent::Entry(Entry::Answered { request, option: None }));
    }
}

fn tail(log: &Path) -> String {
    let text = String::from_utf8_lossy(&fs::read(log).unwrap_or_default()).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(20)..].join("\n")
}
