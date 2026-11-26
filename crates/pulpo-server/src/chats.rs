use std::collections::VecDeque;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::agents::{self, Agent};
use crate::chat::{Chat, ChatEvent, Command, Start};
use crate::proto::{ChatInfo, ChatStatus, ToServer};
use crate::transcript::{self, Entry};
use crate::workspaces::{Phase, Workspace};
use crate::{acp, paths, server, worktree};

type Notify = Arc<dyn Fn(u64, ChatEvent) + Send + Sync>;

#[derive(Serialize, Deserialize)]
struct Saved {
    agent: String,
    session: Option<String>,
}

struct Slot {
    ws: Workspace,
    agent: String,
    found: Option<Agent>,
    chat: Option<Chat>,
    session: Option<String>,
    /// The next start opens a new session instead of the saved one.
    fresh: bool,
    ready: bool,
    read_only: bool,
    turn: bool,
    waiting: Vec<u64>,
    queue: VecDeque<Vec<acp::ContentBlock>>,
    unread: bool,
    error: Option<String>,
    stopping: bool,
    commands: Vec<acp::AvailableCommand>,
    modes: Option<acp::SessionModeState>,
    options: Vec<acp::SessionConfigOption>,
    unsent: Vec<Entry>,
}

pub struct Chats {
    slots: Vec<Slot>,
    notify: Notify,
    held: bool,
    sent: Vec<ChatInfo>,
}

fn root() -> PathBuf {
    paths::state_dir().join(if server::nested() { "chats-nested" } else { "chats" })
}

fn dir(workspace: u64) -> PathBuf {
    root().join(workspace.to_string())
}

fn save(workspace: u64, agent: &str, session: Option<&str>) {
    let saved = Saved { agent: agent.into(), session: session.map(Into::into) };
    let written = fs::create_dir_all(dir(workspace)).and_then(|()| fs::write(dir(workspace).join("chat.json"), serde_json::to_vec(&saved)?));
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

    fn next(&mut self) {
        if let Some(chat) = self.chat.as_ref().filter(|_| self.ready && !self.turn)
            && let Some(prompt) = self.queue.pop_front()
        {
            chat.send(Command::Prompt(prompt));
            self.turn = true;
        }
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
            Err(e) => self.error = Some(format!("{e:#}")),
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
        (self.commands, self.modes, self.options, self.read_only) = Default::default();
        let log = dir(self.ws.id).join("agent.log");
        fs::create_dir_all(dir(self.ws.id))?;
        fs::write(&log, "")?;
        let start = match &self.session {
            Some(session) if !self.fresh => Start::Resume(session.clone()),
            _ => Start::New,
        };
        let env = self.ws.worktree.as_ref().map(worktree::env).unwrap_or_default();
        let (notify, id) = (notify.clone(), self.ws.id);
        let chat = Chat::spawn(&agent, &self.ws.root, env, &log, start, move |event| notify(id, event))
            .with_context(|| format!("{} could not start", agent.command))?;
        self.found = Some(agent);
        Ok(chat)
    }
}

impl Chats {
    pub fn new(notify: impl Fn(u64, ChatEvent) + Send + Sync + 'static) -> Chats {
        Chats { slots: Vec::new(), notify: Arc::new(notify), held: false, sent: Vec::new() }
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
                queued: s.queue.len() as u32,
                commands: s.commands.clone(),
                modes: s.modes.clone(),
                options: s.options.clone(),
                resume: s.found.as_ref().zip(s.session.as_ref()).and_then(|(agent, session)| agent.resume_command(session)),
            })
            .collect()
    }

    pub fn idle(&self) -> bool {
        self.slots.iter().all(|s| !s.turn && s.waiting.is_empty() && s.queue.is_empty() && (s.chat.is_none() || s.ready))
    }

    pub fn running(&self) -> impl Iterator<Item = u64> + '_ {
        self.slots.iter().filter(|s| s.chat.is_some()).map(|s| s.ws.id)
    }

    pub fn stop(&mut self, workspace: u64) {
        for slot in self.slots.iter_mut().filter(|s| s.ws.id == workspace) {
            slot.fresh = false;
            slot.stop();
        }
    }

    /// Stops every agent; true once none runs.
    pub fn hold(&mut self) -> bool {
        self.held = true;
        self.slots.iter_mut().filter(|s| !s.stopping).for_each(Slot::stop);
        self.running().next().is_none()
    }

    pub fn release(&mut self) {
        self.held = false;
    }

    /// Starts a chat per ready workspace and stops those not in `list`, a successful read; folders go with `workspaces::forget`.
    pub fn sync(&mut self, list: &[Workspace]) {
        let listed = |id: u64| list.iter().any(|w| w.id == id);
        self.slots.iter_mut().filter(|s| !listed(s.ws.id)).for_each(Slot::stop);
        self.slots.retain(|s| listed(s.ws.id));
        if self.held {
            return;
        }
        let new: Vec<&Workspace> = list.iter().filter(|w| w.phase == Phase::Ready && !self.slots.iter().any(|s| s.ws.id == w.id)).collect();
        for ws in new {
            let saved: Option<Saved> = fs::read(dir(ws.id).join("chat.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
            let (agent, session) = saved.map(|s| (s.agent, s.session)).unwrap_or_default();
            let mut slot = Slot {
                ws: ws.clone(),
                agent,
                found: None,
                chat: None,
                session,
                fresh: false,
                ready: false,
                read_only: false,
                turn: false,
                waiting: Vec::new(),
                queue: VecDeque::new(),
                unread: false,
                error: None,
                stopping: false,
                commands: Vec::new(),
                modes: None,
                options: Vec::new(),
                unsent: Vec::new(),
            };
            slot.start(&self.notify);
            self.slots.push(slot);
        }
    }

    pub fn transcript(&self, workspace: u64) -> Vec<Entry> {
        transcript::load(&dir(workspace).join("transcript.jsonl")).unwrap_or_else(|e| {
            eprintln!("reading the chat of workspace {workspace}: {e}");
            Vec::new()
        })
    }

    /// The entries recorded since the last call.
    pub fn drain(&mut self) -> Vec<(u64, Entry)> {
        self.slots
            .iter_mut()
            .flat_map(|s| {
                let id = s.ws.id;
                s.unsent.drain(..).map(move |e| (id, e))
            })
            .collect()
    }

    /// The chats, when they changed since the last call.
    pub fn changed(&mut self) -> Option<Vec<ChatInfo>> {
        let list = self.info();
        (list != self.sent).then(|| {
            self.sent = list.clone();
            list
        })
    }

    pub fn request(&mut self, request: ToServer) -> Result<()> {
        let (held, notify) = (self.held, self.notify.clone());
        let workspace = match &request {
            ToServer::Prompt { workspace, .. }
            | ToServer::Cancel { workspace }
            | ToServer::Answer { workspace, .. }
            | ToServer::SetMode { workspace, .. }
            | ToServer::SetOption { workspace, .. }
            | ToServer::NewSession { workspace }
            | ToServer::ChatSeen { workspace }
            | ToServer::RetryChat { workspace } => *workspace,
            _ => return Ok(()),
        };
        let Some(slot) = self.slots.iter_mut().find(|s| s.ws.id == workspace) else { return Ok(()) };
        let send = |command| slot.chat.as_ref().inspect(|chat| chat.send(command)).is_some();
        match request {
            ToServer::Prompt { .. } if slot.read_only => bail!("This session can't be continued here: continue in a new session."),
            ToServer::Prompt { text, images, files, .. } => {
                let mut prompt = vec![acp::ContentBlock::from(text.clone())];
                prompt.extend(images.iter().map(|i| acp::ContentBlock::Image(acp::ImageContent::new(i.data.clone(), i.mime.clone()))));
                prompt.extend(files.iter().map(|f| {
                    let name = f.file_name().unwrap_or_default().to_string_lossy();
                    acp::ContentBlock::ResourceLink(acp::ResourceLink::new(name, file_uri(f)))
                }));
                slot.queue.push_back(prompt);
                slot.record(Entry::Prompt { text, images, files });
                slot.next();
            }
            ToServer::Cancel { .. } => _ = send(Command::Cancel),
            ToServer::Answer { request, option, .. } => _ = send(Command::Answer { request, option }),
            ToServer::SetMode { mode, .. } => _ = send(Command::SetMode(mode)),
            ToServer::SetOption { option, value, .. } => _ = send(Command::SetOption { option, value }),
            ToServer::ChatSeen { .. } => slot.unread = false,
            ToServer::NewSession { .. } if !held => {
                slot.fresh = true;
                match slot.chat {
                    Some(_) => slot.stop(),
                    None => slot.start(&notify),
                }
            }
            ToServer::RetryChat { .. } if !held && slot.chat.is_none() && slot.error.is_some() => slot.start(&notify),
            _ => {}
        }
        Ok(())
    }

    pub fn event(&mut self, workspace: u64, event: ChatEvent) {
        let (held, notify) = (self.held, self.notify.clone());
        let Some(i) = self.slots.iter().position(|s| s.ws.id == workspace) else { return };
        let slot = &mut self.slots[i];
        match event {
            ChatEvent::Ready { session, read_only, modes, options } => {
                if slot.session.as_ref().is_some_and(|s| *s != session) {
                    slot.record(Entry::Started { agent: slot.agent.clone(), session: session.clone() });
                }
                save(workspace, &slot.agent, Some(&session));
                (slot.session, slot.read_only, slot.modes, slot.options) = (Some(session), read_only, modes, options);
                (slot.ready, slot.fresh) = (true, false);
                slot.next();
            }
            ChatEvent::Info(acp::SessionUpdate::AvailableCommandsUpdate(update)) => slot.commands = update.available_commands,
            ChatEvent::Info(acp::SessionUpdate::CurrentModeUpdate(update)) => {
                if let Some(modes) = &mut slot.modes {
                    modes.current_mode_id = update.current_mode_id;
                }
            }
            ChatEvent::Info(acp::SessionUpdate::ConfigOptionUpdate(update)) => slot.options = update.config_options,
            ChatEvent::Info(_) => {}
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
                let error = error.filter(|_| !stopped);
                (slot.chat, slot.ready) = (None, false);
                for request in std::mem::take(&mut slot.waiting) {
                    slot.record(Entry::Answered { request, option: None });
                }
                // The connection can fail mid-turn without the turn's own end.
                if std::mem::take(&mut slot.turn) {
                    slot.unread = true;
                    slot.record(Entry::Ended { stop_reason: None, error: error.clone() });
                }
                slot.error = error;
                if held {
                    self.slots.remove(i);
                } else if stopped && slot.fresh {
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
    fn file_uris_escape_what_a_uri_cant_hold() {
        assert_eq!(file_uri(Path::new("/code/a b/#1 100%.rs")), "file:///code/a%20b/%231%20100%25.rs");
    }
}
