use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, Focusable as _, SystemNotification, Window};
use pulpo_server::changes::Comment;
use pulpo_server::chats::{self, Note};
use pulpo_server::client::{self, Event, Link};
use pulpo_server::proto::{ChatInfo, ChatStatus, Checks, PullInfo, PullState, Review, TermInfo, ToClient, ToServer};
use pulpo_server::transcript::{Change, Transcript};
use pulpo_server::workspaces::{Phase, Workspace};

use crate::shell::NOTES;
use crate::term_view::TermView;
use crate::upgrade;

pub const NOT_CONNECTED: &str = "Not connected to the server yet.";

#[derive(Default)]
pub struct Model {
    pub workspaces: Vec<Workspace>,
    pub current: Option<u64>,
    pub link: Option<Link>,
    pub connected: bool,
    pub upgraded: bool,
    /// This app's build, from when it started.
    pub built: u64,
    /// The repository and label of the workspace this app asked for, and the note to move there: selected once it shows.
    pub pending: Option<(PathBuf, String, Option<(u64, u64)>)>,
    pub terminals: Vec<TermInfo>,
    /// The server sent its terminals on this connection.
    pub listed: bool,
    pub focus_spawned: bool,
    /// Spawned at this app's request, focused as soon as the server lists it.
    pub focus_next: Option<u32>,
    /// The terminal tab each workspace shows; its first terminal when unset or gone.
    pub shown_terminal: HashMap<u64, u32>,
    pub last_terminal: HashMap<u64, u32>,
    /// The panel tab each workspace shows; Changes when unset.
    pub tabs: HashMap<u64, usize>,
    pub new_workspace: bool,
    /// The workspace and id of the note the New workspace page was opened from.
    pub from_note: Option<(u64, u64)>,
    /// Each a note's workspace and id, and the workspace made from it: the note moves there once it is ready.
    pub moves: Vec<(u64, u64, u64)>,
    pub views: HashMap<u32, Entity<TermView>>,
    pub agents: Vec<String>,
    pub comments: HashMap<u64, Vec<Comment>>,
    /// Read from disk the first time a workspace's notes are asked for.
    pub notes: HashMap<u64, Vec<Note>>,
    pub chats: Vec<ChatInfo>,
    /// Workspaces whose agent waited for the user, the latest to start waiting first.
    pub attention: Vec<u64>,
    pub waiting: Vec<u64>,
    pub transcript: Option<(u64, Transcript)>,
    pub skipped: usize,
    /// None until this connection asks for a chat; Some(None) asks for none.
    pub shown_chat: Option<Option<u64>>,
    pub notified: HashMap<u64, Instant>,
    pub pulls: Vec<PullInfo>,
}

impl EventEmitter<Change> for Model {}

/// Only `Unqueued`, for the composer.
impl EventEmitter<ToClient> for Model {}

impl Model {
    pub fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.upgraded = false;
        cx.spawn_in(window, async move |this, cx| {
            let (tx, rx) = smol::channel::unbounded();
            let link = cx
                .background_spawn(async move {
                    client::connect(move |event| {
                        let _ = tx.send_blocking(event);
                    })
                })
                .await;
            match link {
                Ok(link) => this.update(cx, |m, _| m.link = Some(link)).ok()?,
                Err(e) => {
                    eprintln!("{e:#}");
                    cx.update(|window, cx| this.update(cx, |m, cx| m.apply(Event::Gone, window, cx))).ok()?.ok()?;
                }
            }
            while let Ok(event) = rx.recv().await {
                cx.update(|window, cx| this.update(cx, |m, cx| m.apply(event, window, cx))).ok()?.ok()?;
            }
            Some(())
        })
        .detach();
    }

    fn focus_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.focus_next.and_then(|id| self.views.get(&id)) {
            window.focus(&view.focus_handle(cx), cx);
            self.focus_next = None;
        }
    }

    pub fn apply(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Message(ToClient::Hello { protocol, exe, built, .. }) => {
                self.connected = true;
                self.chats.clear();
                self.pulls.clear();
                if let Ok(mine) = std::env::current_exe() {
                    if !self.upgraded && upgrade::should_upgrade(&exe, built, protocol, &mine, self.built) {
                        self.upgraded = true;
                        self.send(&ToServer::Upgrade { exe: mine });
                    } else if upgrade::server_is_newer(&exe, built, protocol, &mine, self.built) {
                        window.push_notification(Notification::info("Pulpo was updated: restart the app to use the new version."), cx);
                    } else if upgrade::blocked_by_other_build(&exe, protocol, &mine) {
                        let message = "Another Pulpo build is running the server. Quit it to use this one.";
                        window.push_notification(Notification::warning(message), cx);
                    }
                }
            }
            Event::Message(ToClient::Workspaces { list }) => {
                let new = self.pending.as_ref().and_then(|(repo, label, _)| {
                    list.iter().filter(|w| &w.repo == repo && &w.label == label && !self.workspaces.iter().any(|o| o.id == w.id)).map(|w| w.id).max()
                });
                if let Some(new) = new {
                    let note = self.pending.take().and_then(|(_, _, note)| note);
                    self.current = Some(new);
                    self.moves.extend(note.map(|(from, id)| (from, id, new)));
                }
                self.workspaces = list;
                for (from, note, to) in std::mem::take(&mut self.moves) {
                    match self.workspaces.iter().find(|w| w.id == to).map(|w| &w.phase) {
                        Some(Phase::Creating { .. } | Phase::SettingUp { .. }) => self.moves.push((from, note, to)),
                        Some(Phase::Ready) => {
                            if let Err(e) = self.move_note(from, note, to, cx) {
                                window.push_notification(Notification::error(format!("The note can't be moved: {e}")), cx);
                            }
                        }
                        _ => {}
                    }
                }
                self.comments.retain(|id, _| self.workspaces.iter().any(|w| w.id == *id));
                self.notes.retain(|id, _| self.workspaces.iter().any(|w| w.id == *id));
                self.tabs.retain(|id, _| self.workspaces.iter().any(|w| w.id == *id));
                self.attention.retain(|id| self.workspaces.iter().any(|w| w.id == *id));
                if self.current().is_none() {
                    self.current = self.workspaces.first().map(|w| w.id);
                }
            }
            Event::Message(ToClient::Error { message }) => {
                self.focus_spawned = false;
                window.push_notification(Notification::error(message), cx);
            }
            Event::Message(ToClient::Terminals { list }) => {
                let known = |t: &TermInfo| self.terminals.iter().any(|old| old.id == t.id && old.tag == t.tag);
                self.views.retain(|id, _| list.iter().any(|t| t.id == *id && known(t)));
                let model = cx.weak_entity();
                for t in &list {
                    self.views.entry(t.id).or_insert_with(|| cx.new(|cx| TermView::new(t.id, model.clone(), cx)));
                }
                (self.terminals, self.listed) = (list, true);
                self.focus_next(window, cx);
            }
            Event::Message(ToClient::Spawned { workspace, id }) => {
                if std::mem::take(&mut self.focus_spawned) {
                    self.shown_terminal.insert(workspace, id);
                    self.focus_next = Some(id);
                    self.focus_next(window, cx);
                }
            }
            Event::Message(ToClient::Copied { text, .. }) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Event::Message(ToClient::Agents { names }) => self.agents = names,
            Event::Message(ToClient::Comments { workspace, list }) => {
                if list.is_empty() {
                    self.comments.remove(&workspace);
                } else {
                    self.comments.insert(workspace, list);
                }
            }
            Event::Message(ToClient::Chats { list, .. }) => {
                let active = window.is_window_active();
                for chat in &list {
                    let body = match chat.status {
                        ChatStatus::Waiting => format!("{} is waiting for your permission", chat.agent),
                        ChatStatus::ToRead => format!("{} finished", chat.agent),
                        _ => continue,
                    };
                    if self.chats.iter().any(|old| old.workspace == chat.workspace && old.status != chat.status) {
                        self.notify(chat.workspace, body, active, cx);
                    }
                }
                self.chats = list;
                self.track_attention();
            }
            Event::Message(ToClient::Transcript { workspace, entries, skipped }) => {
                if self.shown_chat == Some(Some(workspace)) {
                    (self.transcript, self.skipped) = (Some((workspace, Transcript::from_entries(&entries))), skipped);
                    cx.emit(Change::Reset);
                }
            }
            Event::Message(ToClient::ChatEntry { workspace, entry }) => {
                if let Some((_, transcript)) = self.transcript.as_mut().filter(|(w, _)| *w == workspace) {
                    cx.emit(transcript.apply(&entry));
                }
                return;
            }
            Event::Message(unqueued @ ToClient::Unqueued { .. }) => cx.emit(unqueued),
            Event::Message(ToClient::Pulls { list }) => {
                let active = window.is_window_active();
                for new in &list {
                    let Some(old) = self.pull(new.workspace).filter(|old| old.number == new.number) else { continue };
                    let news = if new.state == PullState::Merged && old.state != PullState::Merged {
                        "was merged"
                    } else if new.checks == Some(Checks::Failing) && old.checks != Some(Checks::Failing) {
                        "has a failing check"
                    } else if new.review == Some(Review::Approved) && old.review != Some(Review::Approved) {
                        "was approved"
                    } else if new.comments > old.comments {
                        "has a new comment"
                    } else {
                        continue;
                    };
                    self.notify(new.workspace, format!("#{} {news}", new.number), active, cx);
                }
                self.pulls = list;
            }
            Event::Screen(id, frame) => {
                if let Some(view) = self.views.get(&id) {
                    view.update(cx, |view, cx| {
                        view.apply(frame);
                        cx.notify();
                    });
                }
                return;
            }
            Event::Gone => {
                // A restarted server hands the ids out again, to other terminals.
                self.views.clear();
                (self.connected, self.listed, self.link, self.shown_chat) = (false, false, None, None);
                cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    cx.update(|window, cx| this.update(cx, |m, cx| m.connect(window, cx)))
                })
                .detach();
            }
        }
        cx.notify();
    }

    pub fn groups(&self) -> Vec<(PathBuf, Vec<&Workspace>)> {
        let mut groups: Vec<(PathBuf, Vec<&Workspace>)> = Vec::new();
        for ws in &self.workspaces {
            match groups.iter_mut().find(|(repo, _)| *repo == ws.repo) {
                Some((_, list)) => list.push(ws),
                None => groups.push((ws.repo.clone(), vec![ws])),
            }
        }
        let rank = |w: &Workspace| self.attention.iter().position(|a| *a == w.id).unwrap_or(usize::MAX);
        for (_, list) in &mut groups {
            list.sort_by_key(|w| (rank(w), std::cmp::Reverse(w.id)));
        }
        groups.sort_by_cached_key(|(repo, list)| (rank(list[0]), crate::sidebar::repo_name(repo).to_lowercase(), repo.clone()));
        groups
    }

    fn track_attention(&mut self) {
        let waiting: Vec<u64> = self.chats.iter().filter(|c| matches!(c.status, ChatStatus::Waiting | ChatStatus::ToRead)).map(|c| c.workspace).collect();
        for &id in &waiting {
            if !self.waiting.contains(&id) {
                self.attention.retain(|a| *a != id);
                self.attention.insert(0, id);
            }
        }
        self.waiting = waiting;
    }

    fn notify(&mut self, workspace: u64, body: String, active: bool, cx: &App) {
        let recent = self.notified.get(&workspace).is_some_and(|at| at.elapsed() < Duration::from_secs(10));
        let Some(ws) = self.workspaces.iter().find(|w| w.id == workspace).filter(|_| !active && !recent) else { return };
        cx.show_system_notification(SystemNotification { tag: format!("workspace-{workspace}").into(), title: self.title(ws).into(), body: body.into(), actions: vec![] });
        self.notified.insert(workspace, Instant::now());
    }

    pub fn title(&self, ws: &Workspace) -> String {
        let repo = crate::sidebar::repo_name(&ws.repo);
        if self.workspaces.iter().any(|w| w.repo != ws.repo) && repo != ws.label { format!("{repo} / {}", ws.label) } else { ws.label.clone() }
    }

    pub fn send(&self, message: &ToServer) {
        if let Some(link) = &self.link {
            link.send(message);
        }
    }

    fn area(&self, cx: &App) -> (u16, u16) {
        self.views.values().map(|v| v.read(cx).grid()).find(|&(rows, cols)| rows > 0 && cols > 0).unwrap_or((24, 80))
    }

    pub fn spawn(&self, workspace: u64, cx: &App) {
        let (rows, cols) = self.area(cx);
        self.send(&ToServer::Spawn { workspace, rows, cols });
    }

    pub fn run(&mut self, command: String, reuse: bool, cx: &App) {
        let Some(workspace) = self.current else { return };
        let (rows, cols) = self.area(cx);
        self.focus_spawned = self.link.is_some();
        self.send(&ToServer::Run { workspace, terminal: self.last_terminal.get(&workspace).copied().filter(|_| reuse), command, rows, cols });
    }

    pub fn notes(&mut self, workspace: u64) -> io::Result<&mut Vec<Note>> {
        Ok(match self.notes.entry(workspace) {
            Entry::Occupied(notes) => notes.into_mut(),
            Entry::Vacant(notes) => notes.insert(chats::notes(workspace)?),
        })
    }

    pub fn change_notes(&mut self, workspace: u64, change: impl FnOnce(&mut Vec<Note>), cx: &mut Context<Self>) -> io::Result<()> {
        let notes = self.notes(workspace)?;
        change(notes);
        cx.notify();
        chats::save_notes(workspace, notes)
    }

    /// Saved in `to` before it leaves `from`, so a failed save loses nothing.
    fn move_note(&mut self, from: u64, id: u64, to: u64, cx: &mut Context<Self>) -> io::Result<()> {
        let Some(mut note) = self.notes(from)?.iter().find(|n| n.id == id).cloned() else { return Ok(()) };
        self.change_notes(
            to,
            |notes| {
                (note.id, note.in_prompt) = (notes.iter().map(|n| n.id).max().unwrap_or(0) + 1, true);
                notes.insert(0, note);
            },
            cx,
        )?;
        self.tabs.insert(to, NOTES);
        self.change_notes(from, |notes| notes.retain(|n| n.id != id), cx)
    }

    pub fn tab(&self) -> usize {
        self.current.and_then(|ws| self.tabs.get(&ws)).copied().unwrap_or(0)
    }

    pub fn current(&self) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| Some(w.id) == self.current)
    }

    pub fn pull(&self, workspace: u64) -> Option<&PullInfo> {
        self.pulls.iter().find(|p| p.workspace == workspace)
    }

    pub fn current_chat(&self) -> Option<&ChatInfo> {
        self.chats.iter().find(|c| Some(c.workspace) == self.current)
    }

    pub fn show_chat(&mut self, workspace: Option<u64>, cx: &mut Context<Self>) {
        if self.transcript.as_ref().is_some_and(|(w, _)| Some(*w) != workspace) {
            (self.transcript, self.skipped) = (None, 0);
            cx.emit(Change::Reset);
        }
        if self.link.is_some() && self.shown_chat != Some(workspace) {
            self.shown_chat = Some(workspace);
            self.send(&ToServer::Chat { workspace });
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui_kit::{SystemNotificationResponse, TestAppContext, VisualTestContext};
    use pulpo_server::screen::{Line, Paint, Run, Screen};
    use pulpo_server::transcript::Entry;
    use pulpo_server::workspaces::{Kind, Phase};

    pub(crate) fn ws(id: u64, repo: &str) -> Workspace {
        Workspace { id, label: format!("ws-{id}"), repo: repo.into(), root: repo.into(), kind: Kind::Isolated, phase: Phase::Ready, worktree: None }
    }

    pub(crate) fn pull(workspace: u64, number: u64) -> PullInfo {
        PullInfo { workspace, number, url: format!("https://github.com/o/r/pull/{number}"), state: PullState::Open, review: None, checks: None, unresolved: 0, comments: 0, watching: true }
    }

    #[test]
    fn groups_by_repo_in_name_order_newest_first() {
        let m = Model { workspaces: vec![ws(1, "/c"), ws(2, "/B"), ws(3, "/a"), ws(4, "/c")], current: None, link: None, connected: true, upgraded: false, pending: None, ..Default::default() };
        let g: Vec<(PathBuf, Vec<u64>)> = m.groups().into_iter().map(|(r, l)| (r, l.iter().map(|w| w.id).collect())).collect();
        assert_eq!(g, vec![("/a".into(), vec![3]), ("/B".into(), vec![2]), ("/c".into(), vec![4, 1])]);
    }

    fn chat(workspace: u64) -> ChatInfo {
        ChatInfo { workspace, agent: "Claude".into(), status: ChatStatus::Working, session: None, read_only: false, error: None, queued: 0, queue: vec![], commands: vec![], modes: None, options: vec![], resume: None, usage: None, tasks: vec![] }
    }

    #[test]
    fn a_workspace_that_starts_waiting_goes_and_stays_on_top() {
        let chat = |workspace, status| ChatInfo { status, ..chat(workspace) };
        let mut m = Model { workspaces: vec![ws(1, "/a"), ws(2, "/a"), ws(3, "/a"), ws(4, "/a"), ws(5, "/b")], ..Default::default() };
        let order = |m: &mut Model, chats| {
            m.chats = chats;
            m.track_attention();
            m.groups().into_iter().flat_map(|(_, list)| list.into_iter().map(|w| w.id)).collect::<Vec<_>>()
        };
        assert_eq!(order(&mut m, vec![chat(2, ChatStatus::Waiting)]), vec![2, 4, 3, 1, 5]);
        assert_eq!(order(&mut m, vec![chat(2, ChatStatus::ToRead), chat(3, ChatStatus::Waiting)]), vec![3, 2, 4, 1, 5]);
        assert_eq!(order(&mut m, vec![chat(2, ChatStatus::Quiet), chat(3, ChatStatus::Waiting)]), vec![3, 2, 4, 1, 5]);
        assert_eq!(order(&mut m, vec![chat(5, ChatStatus::ToRead)]), vec![5, 3, 2, 4, 1]);
        assert_eq!(order(&mut m, vec![chat(2, ChatStatus::Waiting)]), vec![2, 3, 4, 1, 5]);
    }

    #[gpui_kit::test]
    fn notifies_only_when_away_once_per_ten_seconds(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_app_identity("sh.pulpo.app", "Pulpo"));
        let model = cx.new(|_| Model { workspaces: vec![ws(1, "/a"), ws(2, "/b")], ..Default::default() });
        let cx = cx.add_empty_window();
        let chats = |cx: &mut VisualTestContext, statuses: &[(u64, ChatStatus)]| {
            let list = statuses.iter().map(|&(workspace, status)| ChatInfo { status, ..chat(workspace) }).collect();
            cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(ToClient::Chats { list, upgrade_waiting: 0 }), window, cx)));
        };
        let shown = |cx: &mut VisualTestContext| cx.shown_system_notifications().into_iter().map(|n| (n.tag.to_string(), n.title.to_string(), n.body.to_string())).collect::<Vec<_>>();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        chats(cx, &[(1, ChatStatus::Waiting)]);
        chats(cx, &[(1, ChatStatus::Working), (2, ChatStatus::Working)]);
        chats(cx, &[(1, ChatStatus::Working), (2, ChatStatus::Waiting)]);
        assert_eq!(shown(cx), vec![]);
        cx.deactivate_window();
        chats(cx, &[(1, ChatStatus::Working), (2, ChatStatus::ToRead)]);
        assert_eq!(shown(cx), vec![("workspace-2".into(), "b / ws-2".into(), "Claude finished".into())]);
        chats(cx, &[(1, ChatStatus::Working), (2, ChatStatus::Waiting)]);
        chats(cx, &[(1, ChatStatus::Working), (2, ChatStatus::Working)]);
        let hello = ToClient::Hello { protocol: 1, pid: 1, exe: std::env::current_exe().unwrap(), built: 0 };
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(hello), window, cx)));
        chats(cx, &[(1, ChatStatus::Waiting)]);
        assert_eq!(shown(cx).len(), 1);
    }

    #[gpui_kit::test]
    fn notifies_on_pull_request_news(cx: &mut TestAppContext) {
        cx.update(|cx| cx.set_app_identity("sh.pulpo.app", "Pulpo"));
        let model = cx.new(|_| Model { workspaces: (1..=6).map(|id| ws(id, "/a")).collect(), ..Default::default() });
        let cx = cx.add_empty_window();
        let pulls = |cx: &mut VisualTestContext, list: Vec<PullInfo>| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(ToClient::Pulls { list }), window, cx)));
        let shown = |cx: &mut VisualTestContext| cx.shown_system_notifications().into_iter().map(|n| (n.tag.to_string(), n.body.to_string())).collect::<Vec<_>>();
        let before: Vec<PullInfo> = (1..=5).map(|id| PullInfo { comments: 1, checks: Some(Checks::Pending), ..pull(id, 10 + id) }).collect();
        cx.deactivate_window();
        pulls(cx, before.clone());
        assert_eq!(shown(cx), vec![]);
        let after = vec![
            PullInfo { comments: 2, ..before[0].clone() },
            PullInfo { checks: Some(Checks::Failing), ..before[1].clone() },
            PullInfo { review: Some(Review::Approved), checks: Some(Checks::Passing), ..before[2].clone() },
            PullInfo { state: PullState::Merged, comments: 2, ..before[3].clone() },
            PullInfo { comments: 0, unresolved: 3, ..before[4].clone() },
            PullInfo { comments: 5, ..pull(6, 16) },
        ];
        pulls(cx, after);
        let expected = [("workspace-1", "#11 has a new comment"), ("workspace-2", "#12 has a failing check"), ("workspace-3", "#13 was approved"), ("workspace-4", "#14 was merged")];
        assert_eq!(shown(cx), expected.map(|(tag, body)| (tag.to_string(), body.to_string())));
    }

    #[gpui_kit::test]
    fn a_click_on_a_notification_selects_its_workspace(cx: &mut TestAppContext) {
        let model = cx.new(|_| Model { workspaces: vec![ws(1, "/a"), ws(2, "/a")], current: Some(1), new_workspace: true, ..Default::default() });
        let window = cx.add_empty_window().update(|window, _| window.window_handle());
        cx.update(|cx| crate::on_notification_click(model.clone(), window, cx));
        let click = |tag: &str| cx.simulate_system_notification_response(SystemNotificationResponse { tag: tag.to_string().into(), action_id: None });
        click("workspace-3");
        assert_eq!(model.read_with(cx, |m, _| (m.current, m.new_workspace)), (Some(1), true));
        click("workspace-2");
        assert_eq!(model.read_with(cx, |m, _| (m.current, m.new_workspace)), (Some(2), false));
    }

    #[gpui_kit::test]
    fn keeps_the_current_workspace_across_updates_and_falls_back(cx: &mut TestAppContext) {
        let comments = HashMap::from([(1, vec![]), (2, vec![])]);
        let model = cx.new(|_| Model { workspaces: vec![ws(1, "/a"), ws(2, "/a")], current: Some(2), link: None, connected: true, upgraded: false, pending: None, comments, attention: vec![2, 1], ..Default::default() });
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, list| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(ToClient::Workspaces { list }), window, cx)));
        apply(cx, vec![ws(1, "/a"), ws(2, "/a"), ws(3, "/a")]);
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(2));
        apply(cx, vec![ws(1, "/a")]);
        assert_eq!(model.read_with(cx, |m, _| (m.current, m.comments.keys().copied().collect::<Vec<_>>(), m.attention.clone())), (Some(1), vec![1], vec![1]));
    }

    #[gpui_kit::test]
    fn selects_the_workspace_it_asked_for_once_it_shows(cx: &mut TestAppContext) {
        let old = Workspace { label: "fix".into(), ..ws(1, "/a") };
        let model = cx.new(|_| Model { workspaces: vec![old.clone()], current: Some(1), link: None, connected: true, upgraded: false, pending: Some(("/a".into(), "fix".into(), None)), ..Default::default() });
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, list| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(ToClient::Workspaces { list }), window, cx)));
        apply(cx, vec![old.clone(), ws(2, "/a")]);
        assert_eq!(model.read_with(cx, |m, _| m.current), Some(1));
        apply(cx, vec![old.clone(), ws(2, "/a"), Workspace { label: "fix".into(), ..ws(3, "/b") }, Workspace { label: "fix".into(), ..ws(4, "/a") }]);
        assert_eq!(model.read_with(cx, |m, _| (m.current, m.pending.clone())), (Some(4), None));
    }

    #[gpui_kit::test]
    fn a_note_moves_into_the_prompt_of_its_workspace_once_set_up(cx: &mut TestAppContext) {
        pulpo_server::paths::use_test_root(&crate::layout::scratch("move-note"));
        let note = |id, text: &str, in_prompt| Note { id, text: text.into(), images: Default::default(), in_prompt };
        chats::save_notes(1, &[note(1, "keep", false), note(2, "ship", false)]).unwrap();
        let fix = |phase| Workspace { label: "fix".into(), phase, ..ws(2, "/a") };
        let model = cx.new(|_| Model { workspaces: vec![ws(1, "/a")], current: Some(1), pending: Some(("/a".into(), "fix".into(), Some((1, 2)))), ..Default::default() });
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, list| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(ToClient::Workspaces { list }), window, cx)));
        apply(cx, vec![ws(1, "/a"), fix(Phase::Creating { pid: 1 })]);
        apply(cx, vec![ws(1, "/a"), fix(Phase::SettingUp { pid: 1, log: "/log".into() })]);
        assert_eq!(model.read_with(cx, |m, _| (m.current, m.moves.clone(), m.tab())), (Some(2), vec![(1, 2, 2)], 0));
        assert_eq!(chats::notes(1).unwrap(), [note(1, "keep", false), note(2, "ship", false)]);
        model.update(cx, |m, _| m.pending = Some(("/a".into(), "other".into(), None)));
        apply(cx, vec![ws(1, "/a"), fix(Phase::SettingUp { pid: 1, log: "/log".into() }), Workspace { label: "other".into(), phase: Phase::Creating { pid: 1 }, ..ws(3, "/a") }]);
        model.update(cx, |m, _| m.current = Some(2));
        apply(cx, vec![ws(1, "/a"), fix(Phase::Ready), Workspace { label: "other".into(), phase: Phase::Creating { pid: 1 }, ..ws(3, "/a") }]);
        assert_eq!(model.read_with(cx, |m, _| (m.moves.clone(), m.tab(), m.notes[&2].clone())), (vec![], NOTES, vec![note(1, "ship", true)]));
        assert_eq!((chats::notes(1).unwrap(), chats::notes(2).unwrap()), (vec![note(1, "keep", false)], vec![note(1, "ship", false)]));
    }

    #[gpui_kit::test]
    fn keeps_a_screen_per_listed_terminal_drops_closed_ones_and_copies(cx: &mut TestAppContext) {
        let model = cx.new(|_| Model::default());
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, event| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(event, window, cx)));
        let frame = |full, rows: &[u16]| {
            let lines = rows.iter().map(|&row| Line { row, runs: vec![Run { text: format!("{full}{row}"), cols: 6, fg: Paint::Default, bg: Paint::Default, flags: 0 }] }).collect();
            Screen { rows: 2, cols: 10, full, lines, cursor: None, modes: Default::default(), display_offset: 0, history: 0, selection: vec![] }
        };
        let info = |id| TermInfo { id, tag: format!("t{id}"), workspace: 1, title: String::new(), cwd: "/".into(), working: false, unread: false };
        apply(cx, Event::Message(ToClient::Terminals { list: vec![info(4)] }));
        apply(cx, Event::Screen(4, frame(true, &[0, 1])));
        apply(cx, Event::Screen(4, frame(false, &[1])));
        apply(cx, Event::Screen(9, frame(true, &[0])));
        let view = model.read_with(cx, |m, _| m.views[&4].clone());
        let texts = view.read_with(cx, |v, _| v.screen().lines.iter().map(|l| l.runs[0].text.clone()).collect::<Vec<_>>());
        assert_eq!(texts, ["true0", "false1"]);
        assert_eq!(model.read_with(cx, |m, _| m.views.keys().copied().collect::<Vec<_>>()), [4]);
        apply(cx, Event::Message(ToClient::Terminals { list: vec![info(5)] }));
        assert_eq!(model.read_with(cx, |m, _| (m.views.keys().copied().collect::<Vec<_>>(), m.terminals.clone())), (vec![5], vec![info(5)]));
        apply(cx, Event::Message(ToClient::Copied { id: 5, text: "picked".into() }));
        assert_eq!(cx.read_from_clipboard().and_then(|c| c.text()), Some("picked".into()));
    }

    #[gpui_kit::test]
    fn forgets_screens_when_the_server_goes_or_a_terminal_changes(cx: &mut TestAppContext) {
        let model = cx.new(|_| Model::default());
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, event| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(event, window, cx)));
        let info = |tag: &str| TermInfo { id: 4, tag: tag.into(), workspace: 1, title: String::new(), cwd: "/".into(), working: false, unread: false };
        let view = |cx: &mut VisualTestContext| model.read_with(cx, |m, _| m.views.get(&4).map(|v| v.entity_id()));
        apply(cx, Event::Message(ToClient::Terminals { list: vec![info("a")] }));
        let first = view(cx);
        apply(cx, Event::Message(ToClient::Terminals { list: vec![info("b")] }));
        assert!(view(cx).is_some() && view(cx) != first, "a reused id gets a fresh screen");
        apply(cx, Event::Gone);
        assert_eq!(view(cx), None);
    }

    #[gpui_kit::test]
    fn keeps_only_the_transcript_of_the_chat_shown(cx: &mut TestAppContext) {
        let (link, sent) = pulpo_server::client::recorder();
        let model = cx.new(|_| Model { workspaces: vec![ws(1, "/a"), ws(2, "/a")], current: Some(1), link: Some(link), ..Default::default() });
        let cx = cx.add_empty_window();
        let apply = |cx: &mut VisualTestContext, message| cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Message(message), window, cx)));
        let prompt = |text: &str| Entry::Prompt { text: text.into(), images: vec![], files: vec![] };
        let shown = |cx: &mut VisualTestContext| model.read_with(cx, |m, _| m.transcript.as_ref().map(|(w, t)| (*w, t.items.len())));
        cx.update(|_, cx| model.update(cx, |m, cx| m.show_chat(Some(1), cx)));
        assert_eq!(*sent.lock().unwrap(), vec![ToServer::Chat { workspace: Some(1) }]);
        apply(cx, ToClient::Transcript { workspace: 2, entries: vec![prompt("other")], skipped: 0 });
        assert_eq!(shown(cx), None);
        apply(cx, ToClient::Transcript { workspace: 1, entries: vec![prompt("one")], skipped: 0 });
        apply(cx, ToClient::ChatEntry { workspace: 2, entry: prompt("other") });
        assert_eq!(shown(cx), Some((1, 1)));
        apply(cx, ToClient::ChatEntry { workspace: 1, entry: prompt("again") });
        assert_eq!(shown(cx), Some((1, 2)));
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(Event::Gone, window, cx)));
        cx.update(|_, cx| model.update(cx, |m, cx| m.show_chat(Some(2), cx)));
        assert_eq!(shown(cx), None, "a disconnected switch drops the old transcript");
        assert_eq!(sent.lock().unwrap().len(), 1);
    }

    #[gpui_kit::test]
    fn sends_upgrade_once_per_connection(cx: &mut TestAppContext) {
        let (link, sent) = pulpo_server::client::recorder();
        let model = cx.new(|_| Model { workspaces: vec![], current: None, link: Some(link), connected: false, upgraded: false, pending: None, ..Default::default() });
        let cx = cx.add_empty_window();
        let me = std::env::current_exe().unwrap();
        let hello = || Event::Message(ToClient::Hello { protocol: 1, pid: 1, exe: me.clone(), built: 0 });
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(hello(), window, cx)));
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(hello(), window, cx)));
        assert_eq!(*sent.lock().unwrap(), vec![ToServer::Upgrade { exe: me.clone() }]);
        cx.update(|_, cx| model.update(cx, |m, _| m.upgraded = false));
        cx.update(|window, cx| model.update(cx, |m, cx| m.apply(hello(), window, cx)));
        assert_eq!(sent.lock().unwrap().len(), 2);
    }
}
