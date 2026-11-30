use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::{ConnectionTo, Responder};
use agent_client_protocol::{ByteStreams, Client, Error, JsonRpcMessage as _, UntypedMessage, is_incoming_transport_closed};
use smol::Async;
use smol::channel::{Receiver, Sender};
use smol::future::{self, FutureExt};

use crate::agents::Agent;
use crate::chats::SavedChat;
use crate::transcript::Entry;
use crate::{acp, server};

pub enum Command {
    Prompt(Vec<acp::ContentBlock>),
    Steer { id: u64, prompt: Vec<acp::ContentBlock> },
    Cancel,
    Answer { request: u64, option: Option<String> },
    SetMode(String),
    SetOption { option: String, value: String },
    Stop,
    HandOver,
}

pub enum Start {
    New,
    Load(String),
    Resume(String),
    Adopt { session: String },
}

#[derive(Debug)]
pub enum ChatEvent {
    Ready { session: String, read_only: bool, modes: Option<acp::SessionModeState>, options: Vec<acp::SessionConfigOption>, can_steer: bool },
    Steered { id: u64, injected: bool },
    Entry(Entry),
    Info(acp::SessionUpdate),
    Task { id: String, description: Option<String>, running: bool },
    Exited { error: Option<String> },
}

pub struct Chat {
    pub pid: i32,
    pub stdin: RawFd,
    pub stdout: RawFd,
    commands: Sender<Command>,
    thread: JoinHandle<()>,
}

type Emit = Arc<dyn Fn(ChatEvent) + Send + Sync>;
type Waiting = Arc<Mutex<HashMap<u64, Responder<acp::RequestPermissionResponse>>>>;

#[derive(Default)]
struct Subagents {
    root: OnceLock<String>,
    said: Mutex<HashMap<String, String>>,
}

enum Step {
    Turn(Result<acp::PromptResponse, Error>),
    Command(Option<Command>),
    Closed,
}

enum End {
    Stopped,
    Closed,
    HandedOver,
}

static REQUESTS: AtomicU64 = AtomicU64::new(1);
/// Claude's adapter's extension: a message for the running turn, which goes on with it.
const STEER: &str = "_session/steering";

impl Chat {
    pub fn spawn(
        agent: &Agent,
        cwd: &Path,
        env: Vec<(String, String)>,
        log: &Path,
        start: Start,
        events: impl Fn(ChatEvent) + Send + 'static,
    ) -> io::Result<Chat> {
        if let Start::Adopt { .. } = start {
            return Err(io::Error::other("a running agent is adopted with Chat::adopt"));
        }
        let mut child = std::process::Command::new(&agent.command)
            .args(&agent.args)
            .current_dir(cwd)
            .env_clear()
            .envs(env)
            .envs(&agent.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::options().create(true).append(true).open(log)?)
            .process_group(0)
            .spawn()?;
        let (stdin, stdout) = (child.stdin.take().unwrap().into(), child.stdout.take().unwrap().into());
        Chat::connect(child.id() as i32, stdin, stdout, cwd, log, start, events)
    }

    pub fn adopt(saved: &SavedChat, log: &Path, events: impl Fn(ChatEvent) + Send + 'static) -> io::Result<Chat> {
        let (stdin, stdout) = unsafe { (OwnedFd::from_raw_fd(saved.stdin), OwnedFd::from_raw_fd(saved.stdout)) };
        Chat::connect(saved.pid, stdin, stdout, Path::new(""), log, Start::Adopt { session: saved.session.clone() }, events)
    }

    fn connect(
        pid: i32,
        stdin: OwnedFd,
        stdout: OwnedFd,
        cwd: &Path,
        log: &Path,
        start: Start,
        events: impl Fn(ChatEvent) + Send + 'static,
    ) -> io::Result<Chat> {
        // Async over copies: once dropped, nothing reads from or closes the pipes a handover keeps.
        let copies = || io::Result::Ok(ByteStreams::new(Async::new(File::from(stdin.try_clone()?))?, Async::new(File::from(stdout.try_clone()?))?));
        let transport = copies().inspect_err(|_| server::stop(pid))?;
        let (commands, rx) = smol::channel::unbounded();
        let (cwd, log) = (cwd.to_path_buf(), log.to_path_buf());
        let events = Mutex::new(events);
        let emit: Emit = Arc::new(move |event| (events.lock().unwrap())(event));
        let (raw_stdin, raw_stdout) = (stdin.as_raw_fd(), stdout.as_raw_fd());
        let thread = std::thread::spawn(move || {
            let outcome = smol::block_on(handle(transport, cwd, start, &rx, emit.clone()));
            if let Ok(End::HandedOver) = outcome {
                let _ = (stdin.into_raw_fd(), stdout.into_raw_fd());
                return;
            }
            let stopped = matches!(outcome, Ok(End::Stopped)) || std::iter::from_fn(|| rx.try_recv().ok()).any(|c| matches!(c, Command::Stop));
            drop((rx, stdin, stdout));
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
        Ok(Chat { pid, stdin: raw_stdin, stdout: raw_stdout, commands, thread })
    }

    pub fn finished(&self) -> bool {
        self.thread.is_finished()
    }

    pub fn send(&self, command: Command) {
        let stop = matches!(command, Command::Stop);
        if self.commands.try_send(command).is_ok() && stop {
            unsafe { libc::kill(-self.pid, libc::SIGTERM) };
        }
    }
}

async fn handle(
    transport: ByteStreams<Async<File>, Async<File>>,
    cwd: PathBuf,
    start: Start,
    commands: &Receiver<Command>,
    emit: Emit,
) -> Result<End, Error> {
    let waiting = Waiting::default();
    let replaying = Arc::new(AtomicBool::new(false));
    let subagents = Arc::new(Subagents::default());
    Client
        .v1()
        .on_receive_notification(
            {
                let (emit, replaying, subagents) = (emit.clone(), replaying.clone(), subagents.clone());
                async move |message: UntypedMessage, _cx| {
                    let replayed = replaying.load(Ordering::SeqCst);
                    if acp::SessionNotification::matches_method(&message.method)
                        && let Some(task) = task(&message.params["update"])
                    {
                        if !replayed {
                            emit(task);
                            if let Some(update) = subagents.card(&message.params["update"]) {
                                emit(ChatEvent::Entry(Entry::Update { update }));
                            }
                        }
                        return Ok(());
                    }
                    let Ok(notification) = acp::SessionNotification::parse_message(&message.method, &message.params) else { return Ok(()) };
                    let child = subagents.root.get().is_some_and(|root| **root != *notification.session_id.0);
                    use acp::SessionUpdate as U;
                    match notification.update {
                        U::AvailableCommandsUpdate(_) | U::CurrentModeUpdate(_) | U::ConfigOptionUpdate(_) | U::UsageUpdate(_) if child => {}
                        info @ (U::AvailableCommandsUpdate(_) | U::CurrentModeUpdate(_) | U::ConfigOptionUpdate(_) | U::UsageUpdate(_)) => emit(ChatEvent::Info(info)),
                        _ if replayed => {}
                        U::AgentMessageChunk(chunk) if child => subagents.hear(&notification.session_id.0, chunk.content),
                        U::AgentThoughtChunk(_) if child => {}
                        mut update => {
                            slim(&mut update);
                            emit(ChatEvent::Entry(Entry::Update { update }))
                        }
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
                    let mut tool_call = request.tool_call;
                    slim_call(&mut tool_call);
                    emit(ChatEvent::Entry(Entry::Permission { request: id, tool_call, options: request.options }));
                    Ok(())
                }
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(transport, async |cx| run(cx, cwd, start, commands, &emit, &waiting, &replaying, &subagents.root).await)
        .await
}

async fn run(
    cx: ConnectionTo<agent_client_protocol::Agent>,
    cwd: PathBuf,
    start: Start,
    commands: &Receiver<Command>,
    emit: &Emit,
    waiting: &Waiting,
    replaying: &AtomicBool,
    root: &OnceLock<String>,
) -> Result<End, Error> {
    if let Start::Load(id) | Start::Resume(id) | Start::Adopt { session: id } = &start {
        let _ = root.set(id.clone());
    }
    let opened = match start {
        Start::Adopt { session } => Some(session),
        Start::New => open(&cx, &cwd, None, commands, emit, replaying).await?,
        Start::Load(id) => open(&cx, &cwd, Some((id, false)), commands, emit, replaying).await?,
        Start::Resume(id) => open(&cx, &cwd, Some((id, true)), commands, emit, replaying).await?,
    };
    let Some(session) = opened else { return Ok(End::Stopped) };
    let _ = root.set(session.clone());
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
            Step::Closed => return Ok(End::Closed),
            Step::Command(None | Some(Command::Stop)) => return Ok(End::Stopped),
            // shortcut: what the agent sends after the hand-over starts is lost, carry it over in the resume file if agents write while idle.
            Step::Command(Some(Command::HandOver)) => return Ok(End::HandedOver),
            Step::Command(Some(Command::Prompt(prompt))) => {
                turn = Some(cx.send_request(acp::PromptRequest::new(session.clone(), prompt)).block_task().boxed());
            }
            Step::Command(Some(Command::Steer { id, prompt })) => {
                let params = serde_json::json!({ "sessionId": session, "prompt": prompt, "_meta": { "steering": { "idleBehavior": "promptRequired" } } });
                let (sent, emit) = (UntypedMessage::new(STEER, params).map(|message| cx.send_request(message)), emit.clone());
                let _ = cx.spawn(async move {
                    let reply = match sent {
                        Ok(sent) => sent.block_task().await,
                        Err(e) => Err(e),
                    };
                    let injected = reply.as_ref().is_ok_and(|reply| reply["outcome"] == "injected");
                    if let Err(e) = reply {
                        eprintln!("the agent refused a steer: {e}");
                    }
                    emit(ChatEvent::Steered { id, injected });
                    Ok(())
                });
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

/// None when stopped first: an agent may never answer while starting.
async fn open(
    cx: &ConnectionTo<agent_client_protocol::Agent>,
    cwd: &Path,
    restore: Option<(String, bool)>,
    commands: &Receiver<Command>,
    emit: &Emit,
    replaying: &AtomicBool,
) -> Result<Option<String>, Error> {
    let opening = async {
        // Claude's adapter reports background work only to a client that declares JetBrains' asyncTasks, and a subagent's end only with nativeSubagentSessions.
        let air = serde_json::json!({"jetbrains": {"air": {"version": 1, "capabilities": ["asyncTasks", "nativeSubagentSessions"]}}});
        let initialize = acp::InitializeRequest::new(ProtocolVersion::V1).client_capabilities(acp::ClientCapabilities::new().meta(air.as_object().cloned()));
        let initialized = cx.send_request(initialize).block_task().await?;
        let can_steer = initialized.meta.as_ref().and_then(|meta| meta.get("steering")).is_some_and(|steering| steering["supported"] == true);
        let caps = initialized.agent_capabilities;
        let (session, read_only, modes, options) = match restore {
            None => {
                let new = cx.send_request(acp::NewSessionRequest::new(cwd)).block_task().await?;
                (new.session_id.to_string(), false, new.modes, new.config_options)
            }
            Some((id, prefer_resume)) if caps.session_capabilities.resume.is_some() && (prefer_resume || !caps.load_session) => {
                let resumed = cx.send_request(acp::ResumeSessionRequest::new(id.clone(), cwd)).block_task().await?;
                (id, false, resumed.modes, resumed.config_options)
            }
            Some((id, _)) if caps.load_session => {
                replaying.store(true, Ordering::SeqCst);
                let loaded = cx.send_request(acp::LoadSessionRequest::new(id.clone(), cwd)).block_task().await;
                replaying.store(false, Ordering::SeqCst);
                let loaded = loaded?;
                (id, false, loaded.modes, loaded.config_options)
            }
            Some((id, _)) => (id, true, None, None),
        };
        emit(ChatEvent::Ready { session: session.clone(), read_only, modes, options: options.unwrap_or_default(), can_steer });
        Ok(Some(session))
    };
    let stopped = async {
        while commands.recv().await.is_ok_and(|c| !matches!(c, Command::Stop)) {}
        Ok(None)
    };
    opening.or(stopped).await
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

fn task(update: &serde_json::Value) -> Option<ChatEvent> {
    let id = update["asyncTaskId"].as_str().or(update["subagentSessionId"].as_str())?.to_string();
    let (description, running) = match update["sessionUpdate"].as_str()? {
        "async_task_spawned" => (update["description"].as_str().map(String::from), true),
        "subagent_spawned" => (update["name"].as_str().map(String::from), true),
        "async_task_state_update" | "subagent_state_update" => (None, matches!(update["state"].as_str(), Some("running" | "paused"))),
        _ => return None,
    };
    Some(ChatEvent::Task { id, description, running })
}

impl Subagents {
    fn card(&self, update: &serde_json::Value) -> Option<acp::SessionUpdate> {
        let id = update["subagentSessionId"].as_str()?;
        if update["sessionUpdate"] == "subagent_spawned" {
            let call = acp::ToolCall::new(id.to_string(), update["name"].as_str()?).kind(acp::ToolKind::Think).status(acp::ToolCallStatus::InProgress);
            return Some(acp::SessionUpdate::ToolCall(call));
        }
        let status = if update["state"] == "completed" { acp::ToolCallStatus::Completed } else { acp::ToolCallStatus::Failed };
        let mut fields = acp::ToolCallUpdateFields::new().status(status);
        // shortcut: the text lives in memory until the end, so an upgrade mid-subagent keeps only what came after it; persist it if that matters.
        if let Some(text) = self.said.lock().unwrap().remove(id) {
            fields = fields.content(vec![acp::ContentBlock::from(text).into()]);
        }
        Some(acp::SessionUpdate::ToolCallUpdate(acp::ToolCallUpdate::new(id.to_string(), fields)))
    }

    fn hear(&self, child: &str, content: acp::ContentBlock) {
        if let acp::ContentBlock::Text(text) = content {
            self.said.lock().unwrap().entry(child.to_string()).or_default().push_str(&text.text);
        }
    }
}

fn slim(update: &mut acp::SessionUpdate) {
    match update {
        acp::SessionUpdate::ToolCall(call) => (call.raw_input, call.raw_output, call.meta) = (None, None, None),
        acp::SessionUpdate::ToolCallUpdate(call) => slim_call(call),
        _ => {}
    }
}

fn slim_call(call: &mut acp::ToolCallUpdate) {
    (call.fields.raw_input, call.fields.raw_output, call.meta) = (None, None, None);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn slim_drops_the_raw_fields_and_keeps_what_is_shown() {
        let raw = json!({"title": "Read a.txt", "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": "one"}}], "rawInput": {"path": "a.txt"}, "rawOutput": "one", "_meta": {"x": 1}});
        for kind in ["tool_call", "tool_call_update"] {
            let mut value = raw.clone();
            value.as_object_mut().unwrap().extend([("sessionUpdate".to_string(), json!(kind)), ("toolCallId".to_string(), json!("t1"))]);
            let mut update: acp::SessionUpdate = serde_json::from_value(value).unwrap();
            slim(&mut update);
            let slim = serde_json::to_value(&update).unwrap();
            for key in ["rawInput", "rawOutput", "_meta"] {
                assert!(slim.get(key).is_none(), "{kind} kept {key}: {slim}");
            }
            for key in ["title", "status", "content"] {
                assert!(slim.get(key).is_some(), "{kind} lost {key}: {slim}");
            }
        }
    }
}
