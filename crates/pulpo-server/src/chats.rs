use std::collections::VecDeque;
use std::fs::{self, DirBuilder};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::agents::{self, Agent};
use crate::chat::{Chat, ChatEvent, Command, Start};
use crate::proto::{ChatInfo, ChatStatus, Queued, ToClient, ToServer};
use crate::transcript::{self, Entry, Image};
use crate::workspaces::{Phase, Workspace};
use crate::{acp, paths, server};

type Notify = Arc<dyn Fn(u64, ChatEvent) + Send + Sync>;

/// Well under the 32 MB an app's queue holds before the server drops it.
const TRANSCRIPT_BYTES: usize = 16 << 20;

#[derive(Serialize, Deserialize)]
struct Saved {
    agent: String,
    session: Option<String>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct SavedChat {
    pub workspace: u64,
    pub agent: String,
    pub session: String,
    pub pid: i32,
    pub stdin: RawFd,
    pub stdout: RawFd,
    pub modes: Option<acp::SessionModeState>,
    pub options: Vec<acp::SessionConfigOption>,
    pub commands: Vec<acp::AvailableCommand>,
    #[serde(default)]
    pub unread: bool,
    #[serde(default)]
    pub usage: Option<acp::UsageUpdate>,
    #[serde(default)]
    pub tasks: Vec<(String, String)>,
    #[serde(default)]
    pub can_steer: bool,
}

struct Pending {
    id: u64,
    text: String,
    images: Vec<Image>,
    files: Vec<PathBuf>,
    /// Already in the transcript, from a steer.
    recorded: bool,
    /// The agent's reply to its steer is still due.
    steering: bool,
}

struct Slot {
    ws: Workspace,
    agent: String,
    found: Option<Agent>,
    chat: Option<Chat>,
    session: Option<String>,
    /// The next start opens a new session instead of the saved one.
    fresh: bool,
    /// Stopped by `hold`: starts again if released before it exits.
    held: bool,
    ready: bool,
    read_only: bool,
    can_steer: bool,
    turn: bool,
    waiting: Vec<u64>,
    // shortcut: the queue is in memory, a server crash loses it, persist it if that shows.
    queue: VecDeque<Pending>,
    last_id: u64,
    unread: bool,
    error: Option<String>,
    stopping: bool,
    commands: Vec<acp::AvailableCommand>,
    modes: Option<acp::SessionModeState>,
    options: Vec<acp::SessionConfigOption>,
    usage: Option<acp::UsageUpdate>,
    /// The agent's background work that runs on: its id and description.
    tasks: Vec<(String, String)>,
    unsent: Vec<Entry>,
}

pub struct Chats {
    slots: Vec<Slot>,
    notify: Notify,
    held: bool,
    /// A nested server's chats start only once an app shows them.
    shown: Vec<u64>,
    dirty: bool,
    sent: (Vec<ChatInfo>, u32),
}

fn root() -> PathBuf {
    paths::state_dir().join(if server::nested() { "chats-nested" } else { "chats" })
}

fn dir(workspace: u64) -> PathBuf {
    root().join(workspace.to_string())
}

fn make_dir(workspace: u64) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir(workspace))
}

fn save(workspace: u64, agent: &str, session: Option<&str>) {
    let saved = Saved { agent: agent.into(), session: session.map(Into::into) };
    let written = make_dir(workspace).and_then(|()| server::write_private(&dir(workspace).join("chat.json"), &serde_json::to_vec(&saved)?));
    if let Err(e) = written {
        eprintln!("saving the chat of workspace {workspace}: {e}");
    }
}

/// Clears what a forgotten workspace with the same id left, and saves the agent a new workspace's chat runs.
pub fn choose(workspace: u64, agent: Option<String>) {
    let _ = fs::remove_dir_all(dir(workspace));
    if let Some(agent) = agent {
        save(workspace, &agent, None);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    pub id: u64,
    pub text: String,
    /// shortcut: images live inline in notes.json and every change rewrites it, move them to files if notes get slow.
    #[serde(default)]
    pub images: Arc<[Image]>,
    #[serde(skip)]
    pub in_prompt: bool,
}

/// In the chat's folder, so they go with their workspace.
fn notes_path(workspace: u64) -> PathBuf {
    dir(workspace).join("notes.json")
}

/// The first version kept one Markdown note: it becomes the first card.
pub fn notes(workspace: u64) -> io::Result<Vec<Note>> {
    let missing = |e: io::Error| if e.kind() == io::ErrorKind::NotFound { Ok(Default::default()) } else { Err(e) };
    match fs::read(notes_path(workspace)) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
        Err(e) => {
            missing(e)?;
            let old = fs::read_to_string(dir(workspace).join("notes.md")).or_else(missing)?;
            Ok(Some(old.trim()).filter(|text| !text.is_empty()).map(|text| Note { id: 1, text: text.into(), images: Default::default(), in_prompt: false }).into_iter().collect())
        }
    }
}

pub fn save_notes(workspace: u64, notes: &[Note]) -> io::Result<()> {
    make_dir(workspace)?;
    let (file, tmp) = (notes_path(workspace), dir(workspace).join("notes.json.tmp"));
    server::write_private(&tmp, &serde_json::to_vec_pretty(notes)?)?;
    fs::rename(&tmp, &file)
}

/// Both servers' chats: the workspace is gone for every server.
pub fn forget(workspace: u64) {
    for name in ["chats", "chats-nested"] {
        let _ = fs::remove_dir_all(paths::state_dir().join(name).join(workspace.to_string()));
    }
}

fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => uri.push(b as char),
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri
}

impl Slot {
    fn new(ws: Workspace, agent: String, session: Option<String>) -> Slot {
        Slot {
            ws,
            agent,
            found: None,
            chat: None,
            session,
            fresh: false,
            held: false,
            ready: false,
            read_only: false,
            can_steer: false,
            turn: false,
            waiting: Vec::new(),
            queue: VecDeque::new(),
            last_id: 0,
            unread: false,
            error: None,
            stopping: false,
            commands: Vec::new(),
            modes: None,
            options: Vec::new(),
            usage: None,
            tasks: Vec::new(),
            unsent: Vec::new(),
        }
    }

    fn working(&self) -> bool {
        self.turn || !self.waiting.is_empty() || !self.queue.is_empty()
    }

    fn idle(&self) -> bool {
        !self.working() && !self.stopping
    }

    fn status(&self) -> ChatStatus {
        match () {
            _ if self.chat.is_none() && self.error.is_some() => ChatStatus::Failed,
            _ if self.chat.is_some() && !self.ready => ChatStatus::Starting,
            _ if !self.waiting.is_empty() => ChatStatus::Waiting,
            _ if self.turn => ChatStatus::Working,
            _ if self.unread => ChatStatus::ToRead,
            _ => ChatStatus::Quiet,
        }
    }

    fn record(&mut self, entry: Entry) {
        if let Err(e) = transcript::append(&dir(self.ws.id).join("transcript.jsonl"), &entry) {
            eprintln!("saving the chat of workspace {}: {e}", self.ws.id);
        }
        self.unsent.push(entry);
    }

    fn drop_queue(&mut self) {
        if !self.queue.is_empty() {
            for Pending { text, images, files, .. } in std::mem::take(&mut self.queue) {
                self.record(Entry::Prompt { text, images, files });
            }
            self.record(Entry::Ended { stop_reason: None, error: Some("Not sent: the agent stopped before it could answer.".into()) });
        }
    }

    fn next(&mut self) {
        if self.chat.is_none() || !self.ready || self.turn || self.queue.front().is_some_and(|p| p.steering) {
            return;
        }
        let Some(pending) = self.queue.pop_front() else { return };
        let prompt = self.prompt(&pending);
        if !pending.recorded {
            let Pending { text, images, files, .. } = pending;
            self.record(Entry::Prompt { text, images, files });
        }
        if let Some(chat) = &self.chat {
            chat.send(Command::Prompt(prompt));
        }
        self.turn = true;
    }

    fn prompt(&self, Pending { text, images, files, .. }: &Pending) -> Vec<acp::ContentBlock> {
        let mut prompt = vec![acp::ContentBlock::from(text.clone())];
        prompt.extend(images.iter().map(|i| acp::ContentBlock::Image(acp::ImageContent::new(i.data.clone(), i.mime.clone()))));
        prompt.extend(files.iter().map(|f| {
            let name = f.file_name().unwrap_or_default().to_string_lossy();
            acp::ContentBlock::ResourceLink(acp::ResourceLink::new(name, file_uri(&self.ws.root.join(f))))
        }));
        prompt
    }

    fn send_now(&mut self, i: usize, steer: bool) {
        let Some(mut pending) = self.queue.remove(i) else { return };
        if self.turn {
            let command = if steer && self.can_steer {
                self.record(Entry::Prompt { text: pending.text.clone(), images: pending.images.clone(), files: pending.files.clone() });
                (pending.recorded, pending.steering) = (true, true);
                Command::Steer { id: pending.id, prompt: self.prompt(&pending) }
            } else {
                Command::Cancel
            };
            if let Some(chat) = &self.chat {
                chat.send(command);
            }
        }
        self.queue.push_front(pending);
    }

    fn stop(&mut self) {
        if let Some(chat) = &self.chat {
            chat.send(Command::Stop);
            self.stopping = true;
        }
    }

    fn start(&mut self, notify: &Notify) {
        match self.spawn(notify) {
            Ok(chat) => (self.chat, self.error) = (Some(chat), None),
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                self.drop_queue();
            }
        }
    }

    /// Without a saved agent, the first in `agents.toml`, saved once it resolves.
    fn spawn(&mut self, notify: &Notify) -> Result<Chat> {
        let agent = match self.agent.as_str() {
            "" => agents::load()?.into_iter().next().context("agents.toml lists no agent")?,
            name => agents::find(name)?,
        };
        if self.agent.is_empty() {
            self.agent = agent.name.clone();
            save(self.ws.id, &self.agent, self.session.as_deref());
        }
        (self.usage, self.tasks, self.read_only) = Default::default();
        let log = dir(self.ws.id).join("agent.log");
        make_dir(self.ws.id)?;
        server::write_private(&log, b"")?;
        let start = match &self.session {
            Some(session) if !self.fresh => Start::Resume(session.clone()),
            _ => Start::New,
        };
        let env = server::terminal_env(&self.ws, &format!("{}-chat-{}", std::process::id(), self.ws.id));
        let (notify, id) = (notify.clone(), self.ws.id);
        let chat = Chat::spawn(&agent, &self.ws.root, env, &log, start, move |event| notify(id, event))
            .with_context(|| format!("{} could not start", agent.command))?;
        self.found = Some(agent);
        Ok(chat)
    }
}

impl Chats {
    pub fn new(notify: impl Fn(u64, ChatEvent) + Send + Sync + 'static) -> Chats {
        Chats { slots: Vec::new(), notify: Arc::new(notify), held: false, shown: Vec::new(), dirty: false, sent: Default::default() }
    }

    pub fn info(&self) -> Vec<ChatInfo> {
        self.slots
            .iter()
            .map(|s| ChatInfo {
                workspace: s.ws.id,
                agent: s.agent.clone(),
                status: s.status(),
                session: s.session.clone(),
                read_only: s.read_only,
                error: s.error.clone(),
                queued: s.queue.iter().filter(|p| !p.recorded).count() as u32,
                queue: s.queue.iter().filter(|p| !p.recorded).map(|p| Queued { id: p.id, text: p.text.clone(), files: p.files.clone(), images: p.images.len() as u32 }).collect(),
                commands: s.commands.clone(),
                modes: s.modes.clone(),
                options: s.options.clone(),
                usage: s.usage.clone(),
                tasks: s.tasks.iter().map(|(_, description)| description.clone()).collect(),
                resume: s.found.as_ref().zip(s.session.as_ref()).and_then(|(agent, session)| agent.resume_command(session)),
            })
            .collect()
    }

    pub fn busy(&self) -> u32 {
        self.slots.iter().filter(|s| !s.idle()).count() as u32
    }

    pub fn working(&self) -> bool {
        self.slots.iter().any(Slot::working)
    }

    pub fn running(&self) -> impl Iterator<Item = u64> + '_ {
        self.slots.iter().filter(|s| s.chat.is_some()).map(|s| s.ws.id)
    }

    pub fn accepts(&self, workspace: u64) -> bool {
        self.slots.iter().any(|s| s.ws.id == workspace && s.ws.phase == Phase::Ready && s.chat.is_some() && s.ready && !s.read_only && !s.stopping)
    }

    pub fn stop(&mut self, workspace: u64) {
        self.dirty = true;
        for slot in self.slots.iter_mut().filter(|s| s.ws.id == workspace) {
            (slot.fresh, slot.held) = (false, false);
            slot.stop();
        }
    }

    /// Stops the chats that aren't ready on a session, which the next server starts again; true once only ready ones run.
    pub fn hold(&mut self) -> bool {
        (self.held, self.dirty) = (true, true);
        let unready = |s: &Slot| s.chat.is_some() && (!s.ready || s.read_only);
        for slot in self.slots.iter_mut().filter(|s| unready(s) && !s.stopping) {
            slot.held = true;
            slot.stop();
        }
        !self.slots.iter().any(unready)
    }

    pub fn hand_over(&mut self) -> Vec<SavedChat> {
        let mut saved = Vec::new();
        for slot in &self.slots {
            let Some(chat) = &slot.chat else { continue };
            chat.send(Command::HandOver);
            saved.push(SavedChat {
                workspace: slot.ws.id,
                agent: slot.agent.clone(),
                session: slot.session.clone().unwrap_or_default(),
                pid: chat.pid,
                stdin: chat.stdin,
                stdout: chat.stdout,
                modes: slot.modes.clone(),
                options: slot.options.clone(),
                commands: slot.commands.clone(),
                unread: slot.unread,
                usage: slot.usage.clone(),
                tasks: slot.tasks.clone(),
                can_steer: slot.can_steer,
            });
        }
        saved
    }

    pub fn finished(&self) -> bool {
        self.slots.iter().filter_map(|s| s.chat.as_ref()).all(Chat::finished)
    }

    /// Its agent stops when its workspace isn't in `list`.
    pub fn adopt(&mut self, saved: SavedChat, list: &[Workspace]) {
        self.dirty = true;
        let (notify, id) = (self.notify.clone(), saved.workspace);
        self.slots.retain(|s| s.ws.id != id);
        let chat = match Chat::adopt(&saved, &dir(id).join("agent.log"), move |event| notify(id, event)) {
            Ok(chat) => chat,
            Err(e) => return eprintln!("the agent of workspace {id} not kept: {e}"),
        };
        let Some(ws) = list.iter().find(|w| w.id == id) else { return };
        let mut slot = Slot::new(ws.clone(), saved.agent, Some(saved.session));
        slot.found = agents::find(&slot.agent).ok();
        (slot.chat, slot.ready, slot.modes, slot.options, slot.commands, slot.unread, slot.usage, slot.tasks) = (Some(chat), true, saved.modes, saved.options, saved.commands, saved.unread, saved.usage, saved.tasks);
        slot.can_steer = saved.can_steer;
        self.slots.push(slot);
    }

    /// Whether it was held.
    pub fn release(&mut self) -> bool {
        std::mem::take(&mut self.held)
    }

    pub fn show(&mut self, workspace: u64, list: &[Workspace]) {
        if !self.shown.contains(&workspace) {
            self.shown.push(workspace);
            self.sync(list);
        }
    }

    /// Starts a chat per ready workspace and stops those not in `list`, a successful read; folders go with `workspaces::forget`.
    pub fn sync(&mut self, list: &[Workspace]) {
        self.dirty = true;
        let listed = |id: u64| list.iter().any(|w| w.id == id && !matches!(w.phase, Phase::SetupFailed { .. }));
        self.slots.iter_mut().filter(|s| !listed(s.ws.id)).for_each(Slot::stop);
        self.slots.retain(|s| listed(s.ws.id));
        for slot in &mut self.slots {
            if let Some(ws) = list.iter().find(|w| w.id == slot.ws.id) {
                slot.ws = ws.clone();
            }
        }
        if self.held {
            return;
        }
        // Starts while the setup runs, so the agent is ready when the setup ends.
        let wanted = |w: &Workspace| matches!(w.phase, Phase::Ready | Phase::SettingUp { .. }) && (!server::nested() || self.shown.contains(&w.id));
        let new: Vec<&Workspace> = list.iter().filter(|w| wanted(w) && !self.slots.iter().any(|s| s.ws.id == w.id)).collect();
        for ws in new {
            let saved: Option<Saved> = fs::read(dir(ws.id).join("chat.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
            let (agent, session) = saved.map(|s| (s.agent, s.session)).unwrap_or_default();
            let mut slot = Slot::new(ws.clone(), agent, session);
            slot.start(&self.notify);
            self.slots.push(slot);
        }
    }

    pub fn transcript(&self, workspace: u64) -> (Vec<Entry>, usize) {
        transcript::tail(&dir(workspace).join("transcript.jsonl"), TRANSCRIPT_BYTES).unwrap_or_else(|e| {
            eprintln!("reading the chat of workspace {workspace}: {e}");
            (Vec::new(), 0)
        })
    }

    pub fn drain(&mut self) -> Vec<(u64, Entry)> {
        self.slots
            .iter_mut()
            .flat_map(|s| {
                let id = s.ws.id;
                s.unsent.drain(..).map(move |e| (id, e))
            })
            .collect()
    }

    /// The chats, when they or `upgrade_waiting` changed since the last call.
    pub fn changed(&mut self, upgrade_waiting: u32) -> Option<Vec<ChatInfo>> {
        if !std::mem::take(&mut self.dirty) && upgrade_waiting == self.sent.1 {
            return None;
        }
        let now = (self.info(), upgrade_waiting);
        (now != self.sent).then(|| {
            self.sent = now.clone();
            now.0
        })
    }

    /// What to reply to the app that asked.
    pub fn request(&mut self, request: ToServer) -> Result<Option<ToClient>> {
        self.dirty = true;
        let (held, notify) = (self.held, self.notify.clone());
        let workspace = match &request {
            ToServer::Prompt { workspace, .. }
            | ToServer::Cancel { workspace }
            | ToServer::Answer { workspace, .. }
            | ToServer::SetMode { workspace, .. }
            | ToServer::SetOption { workspace, .. }
            | ToServer::NewSession { workspace }
            | ToServer::ChatSeen { workspace }
            | ToServer::RetryChat { workspace }
            | ToServer::Unqueue { workspace, .. }
            | ToServer::SendNow { workspace, .. } => *workspace,
            _ => return Ok(None),
        };
        let Some(slot) = self.slots.iter_mut().find(|s| s.ws.id == workspace) else { return Ok(None) };
        let send = |command| slot.chat.as_ref().inspect(|chat| chat.send(command)).is_some();
        match request {
            ToServer::Prompt { .. } if slot.read_only => bail!("This session can't be continued here: continue in a new session."),
            ToServer::Prompt { text, images, files, .. } => {
                slot.last_id += 1;
                slot.queue.push_back(Pending { id: slot.last_id, text, images, files, recorded: false, steering: false });
                slot.next();
                if slot.chat.is_none() {
                    slot.drop_queue();
                }
            }
            ToServer::Unqueue { id, edit, .. } => {
                if let Some(Pending { text, images, files, .. }) = slot.queue.iter().position(|p| p.id == id && !p.recorded).and_then(|i| slot.queue.remove(i))
                    && edit
                {
                    return Ok(Some(ToClient::Unqueued { workspace, text, files, images }));
                }
            }
            ToServer::SendNow { id, .. } => {
                if let Some(i) = slot.queue.iter().position(|p| p.id == id && !p.recorded) {
                    slot.send_now(i, true);
                }
            }
            ToServer::Cancel { .. } => _ = send(Command::Cancel),
            ToServer::Answer { request, option, .. } => _ = send(Command::Answer { request, option }),
            ToServer::SetMode { mode, .. } => _ = send(Command::SetMode(mode)),
            ToServer::SetOption { option, value, .. } => _ = send(Command::SetOption { option, value }),
            ToServer::ChatSeen { .. } => slot.unread = false,
            ToServer::NewSession { .. } if !held => {
                (slot.fresh, slot.ready) = (true, false);
                // Clears the chat now: the new session's id only comes once the old agent stopped and a new one started.
                if slot.session.take().is_some() {
                    slot.record(Entry::Started { agent: slot.agent.clone(), session: String::new() });
                }
                match slot.chat {
                    Some(_) => slot.stop(),
                    None => slot.start(&notify),
                }
            }
            ToServer::RetryChat { .. } if !held && slot.chat.is_none() && slot.error.is_some() => slot.start(&notify),
            _ => {}
        }
        Ok(None)
    }

    pub fn event(&mut self, workspace: u64, event: ChatEvent) {
        self.dirty |= !matches!(event, ChatEvent::Entry(Entry::Update { .. }));
        let (held, notify) = (self.held, self.notify.clone());
        let Some(i) = self.slots.iter().position(|s| s.ws.id == workspace) else { return };
        let slot = &mut self.slots[i];
        match event {
            ChatEvent::Ready { session, read_only, modes, options, can_steer } => {
                slot.can_steer = can_steer;
                if slot.session.as_ref().is_some_and(|s| *s != session) {
                    slot.record(Entry::Started { agent: slot.agent.clone(), session: session.clone() });
                }
                save(workspace, &slot.agent, Some(&session));
                (slot.session, slot.read_only, slot.modes, slot.options) = (Some(session), read_only, modes, options);
                (slot.ready, slot.fresh) = (true, false);
                slot.next();
            }
            ChatEvent::Steered { id, injected } => {
                let Some(i) = slot.queue.iter().position(|p| p.id == id) else { return };
                slot.queue[i].steering = false;
                if injected {
                    slot.queue.remove(i);
                } else {
                    slot.send_now(i, false);
                }
                slot.next();
            }
            ChatEvent::Info(acp::SessionUpdate::AvailableCommandsUpdate(update)) => slot.commands = update.available_commands,
            ChatEvent::Info(acp::SessionUpdate::CurrentModeUpdate(update)) => {
                if let Some(modes) = &mut slot.modes {
                    modes.current_mode_id = update.current_mode_id;
                }
            }
            ChatEvent::Info(acp::SessionUpdate::ConfigOptionUpdate(update)) => slot.options = update.config_options,
            ChatEvent::Info(acp::SessionUpdate::UsageUpdate(update)) => slot.usage = Some(update),
            ChatEvent::Info(_) => {}
            ChatEvent::Task { id, description, running } => {
                if !running {
                    slot.tasks.retain(|(task, _)| *task != id);
                } else if let Some(description) = description
                    && !slot.tasks.iter().any(|(task, _)| *task == id)
                {
                    slot.tasks.push((id, description));
                }
            }
            ChatEvent::Entry(entry) => {
                match &entry {
                    Entry::Permission { request, .. } => slot.waiting.push(*request),
                    Entry::Answered { request, .. } => slot.waiting.retain(|r| r != request),
                    Entry::Ended { .. } => (slot.turn, slot.unread) = (false, true),
                    _ => {}
                }
                let ended = matches!(entry, Entry::Ended { .. });
                slot.record(entry);
                if ended {
                    slot.next();
                }
            }
            ChatEvent::Exited { error } => {
                let stopped = std::mem::take(&mut slot.stopping);
                let held_stop = std::mem::take(&mut slot.held);
                let error = error.filter(|_| !stopped);
                (slot.chat, slot.ready) = (None, false);
                for (id, _) in std::mem::take(&mut slot.tasks) {
                    let failed = acp::ToolCallUpdateFields::new().status(acp::ToolCallStatus::Failed);
                    slot.record(Entry::Update { update: acp::SessionUpdate::ToolCallUpdate(acp::ToolCallUpdate::new(id, failed)) });
                }
                for request in std::mem::take(&mut slot.waiting) {
                    slot.record(Entry::Answered { request, option: None });
                }
                // The connection can fail mid-turn without the turn's own end.
                if std::mem::take(&mut slot.turn) {
                    slot.unread = true;
                    slot.record(Entry::Ended { stop_reason: None, error: error.clone() });
                }
                slot.error = error;
                // Whether the agent took a steer is lost with it: treat it as unsent.
                slot.queue.iter_mut().for_each(|p| (p.recorded, p.steering) = (false, false));
                let restart = !held && stopped && (slot.fresh || held_stop);
                if !restart {
                    slot.drop_queue();
                }
                if held && stopped {
                    self.slots.remove(i);
                } else if restart {
                    slot.start(&notify);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_versions_note_becomes_the_first_card() {
        paths::use_test_root(&crate::scratch("notes"));
        assert_eq!(notes(1).unwrap(), []);
        make_dir(1).unwrap();
        fs::write(dir(1).join("notes.md"), "- [ ] ship\n").unwrap();
        assert_eq!(notes(1).unwrap(), [Note { id: 1, text: "- [ ] ship".into(), images: Default::default(), in_prompt: false }]);
        save_notes(1, &[]).unwrap();
        assert_eq!(notes(1).unwrap(), []);
    }

    #[test]
    fn file_uris_escape_what_a_uri_cant_hold() {
        assert_eq!(file_uri(Path::new("/code/a b/#1 100%.rs")), "file:///code/a%20b/%231%20100%25.rs");
    }
}
