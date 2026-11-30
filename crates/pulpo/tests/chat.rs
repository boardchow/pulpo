mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use pulpo_server::acp;
use pulpo_server::agents::Agent;
use pulpo_server::chat::{Chat, ChatEvent, Command, Start};
use pulpo_server::proto::{ChatInfo, ChatStatus, ToClient, ToServer};
use pulpo_server::transcript::{Entry, Image, Item, Transcript};

struct Fake {
    chat: Chat,
    events: Receiver<ChatEvent>,
    dir: PathBuf,
}

fn fake(env: &[(&str, &str)], start: Start) -> Fake {
    let dir = common::state();
    let agent = Agent { name: "Fake".into(), command: common::fake_agent().display().to_string(), args: vec![], env: Default::default(), resume: None };
    let mut env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    env.push(("FAKE_AGENT_LOG".into(), dir.join("agent.log").display().to_string()));
    let (tx, events) = mpsc::channel();
    let chat = Chat::spawn(&agent, &dir, env, &dir.join("stderr.log"), start, move |event| {
        let _ = tx.send(event);
    })
    .unwrap();
    Fake { chat, events, dir }
}

fn prompt(text: &str) -> Command {
    Command::Prompt(vec![acp::ContentBlock::from(text)])
}

impl Fake {
    fn next(&self) -> ChatEvent {
        self.events.recv_timeout(Duration::from_secs(5)).expect("no event within 5 s")
    }

    fn ready(&self) -> ChatEvent {
        loop {
            match self.next() {
                ready @ ChatEvent::Ready { .. } => return ready,
                ChatEvent::Exited { error } => panic!("exited before ready: {error:?}"),
                _ => {}
            }
        }
    }

    fn entry(&self) -> Entry {
        loop {
            match self.next() {
                ChatEvent::Entry(entry) => return entry,
                ChatEvent::Exited { error } => panic!("exited: {error:?}"),
                _ => {}
            }
        }
    }

    fn permission(&self) -> u64 {
        loop {
            if let Entry::Permission { request, .. } = self.entry() {
                return request;
            }
        }
    }

    fn until_ended(&self) -> Vec<Entry> {
        let mut entries = vec![];
        loop {
            let entry = self.entry();
            let ended = matches!(entry, Entry::Ended { .. });
            entries.push(entry);
            if ended {
                return entries;
            }
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.chat.send(Command::Stop);
        let end = Instant::now() + Duration::from_secs(5);
        let exited = loop {
            match self.events.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(ChatEvent::Exited { .. }) | Err(RecvTimeoutError::Disconnected) => break true,
                Err(RecvTimeoutError::Timeout) => break false,
                Ok(_) => {}
            }
        };
        if !exited {
            let _ = std::process::Command::new("kill").args(["-9", &format!("-{}", self.chat.pid)]).status();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_prompt_streams_and_ends() {
    let fake = fake(&[], Start::New);
    fake.ready();
    fake.chat.send(prompt("hello"));
    let entries = fake.until_ended();
    assert_eq!(
        Transcript::from_entries(&entries).items,
        [Item::Agent { markdown: "echo: hello".into() }, Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None }]
    );
}

#[test]
fn a_permission_waits_for_its_answer() {
    let fake = fake(&[], Start::New);
    fake.ready();
    fake.chat.send(prompt("ask"));
    let (request, options) = loop {
        if let Entry::Permission { request, options, .. } = fake.entry() {
            break (request, options);
        }
    };
    assert_eq!(options.len(), 2);
    let quiet = Instant::now() + Duration::from_millis(500);
    while let Ok(event) = fake.events.recv_timeout(quiet.saturating_duration_since(Instant::now())) {
        assert!(!matches!(event, ChatEvent::Entry(Entry::Ended { .. })), "the turn ended before its answer");
    }
    fake.chat.send(Command::Answer { request, option: Some("allow".into()) });
    let entries = fake.until_ended();
    assert!(entries.contains(&Entry::Answered { request, option: Some("allow".into()) }), "{entries:?}");
    let completed = entries.iter().any(|e| {
        matches!(e, Entry::Update { update: acp::SessionUpdate::ToolCallUpdate(u) } if u.fields.status == Some(acp::ToolCallStatus::Completed))
    });
    assert!(completed, "{entries:?}");
    assert!(matches!(entries.last(), Some(Entry::Ended { stop_reason: Some(acp::StopReason::EndTurn), .. })));
}

#[test]
fn cancel_ends_a_turn() {
    let fake = fake(&[], Start::New);
    fake.ready();
    fake.chat.send(prompt("wait"));
    fake.chat.send(Command::Cancel);
    let entries = fake.until_ended();
    assert!(matches!(entries.last(), Some(Entry::Ended { stop_reason: Some(acp::StopReason::Cancelled), .. })), "{entries:?}");
}

#[test]
fn load_skips_the_replay() {
    let fake = fake(&[], Start::Load("s-1".into()));
    let mut seen = vec![];
    let ready = loop {
        match fake.next() {
            ready @ ChatEvent::Ready { .. } => break ready,
            event => seen.push(event),
        }
    };
    assert!(matches!(ready, ChatEvent::Ready { ref session, read_only: false, .. } if session == "s-1"));
    while let Ok(event) = fake.events.recv_timeout(Duration::from_millis(300)) {
        seen.push(event);
    }
    assert!(seen.iter().all(|e| !format!("{e:?}").contains("replayed")), "{seen:?}");
    let log = std::fs::read_to_string(fake.dir.join("agent.log")).unwrap();
    assert!(log.lines().any(|l| l == "session/load"), "{log}");
}

#[test]
fn no_load_is_read_only() {
    let fake = fake(&[("FAKE_AGENT_NO_LOAD", "1")], Start::Load("s-1".into()));
    assert!(matches!(fake.ready(), ChatEvent::Ready { read_only: true, .. }));
}

#[test]
fn a_crash_ends_the_turn_and_exits_with_its_stderr() {
    let fake = fake(&[], Start::New);
    fake.ready();
    fake.chat.send(prompt("crash"));
    assert!(matches!(fake.entry(), Entry::Ended { stop_reason: None, error: Some(_) }));
    let error = loop {
        if let ChatEvent::Exited { error } = fake.next() {
            break error;
        }
    };
    assert_eq!(error.as_deref(), Some("boom"));
}

#[test]
fn a_turn_ending_drops_its_pending_permission() {
    let fake = fake(&[], Start::New);
    fake.ready();
    fake.chat.send(prompt("ask"));
    let request = fake.permission();
    std::process::Command::new("kill").args(["-9", &fake.chat.pid.to_string()]).status().unwrap();
    let entries = fake.until_ended();
    assert!(matches!(&entries[..], [.., Entry::Answered { request: r, option: None }, Entry::Ended { error: Some(_), .. }] if *r == request), "{entries:?}");
}

struct Served {
    state: PathBuf,
    server: std::process::Child,
    conn: common::Conn,
}

impl Served {
    fn start(state: PathBuf) -> Served {
        let server = common::serve(&state);
        let conn = common::Conn::open(&common::sock(&state));
        Served { state, server, conn }
    }

    fn folder(&mut self, agent: Option<&str>) -> u64 {
        let repo = self.state.join("code/shop");
        std::fs::create_dir_all(&repo).unwrap();
        common::git(&repo, &["init", "-q"]);
        self.conn.send(&ToServer::Create { repo, name: String::new(), branch: None, isolated: false, agent: agent.map(Into::into) });
        let ToClient::Workspaces { list } = self.conn.until(|m| matches!(m, ToClient::Workspaces { list } if !list.is_empty())) else { unreachable!() };
        list[0].id
    }

    fn restart(&mut self) {
        self.server.kill().unwrap();
        self.server.wait().unwrap();
        self.conn.hung_up();
        self.server = common::serve(&self.state);
        self.conn = common::Conn::open(&common::sock(&self.state));
    }

    fn chat(&mut self, ws: u64, pred: impl Fn(&ChatInfo) -> bool) -> ChatInfo {
        let found = |list: &[ChatInfo]| list.iter().find(|c| c.workspace == ws && pred(c)).cloned();
        let ToClient::Chats { list, .. } = self.conn.until(|m| matches!(m, ToClient::Chats { list, .. } if found(list).is_some())) else { unreachable!() };
        found(&list).unwrap()
    }

    fn show(&mut self, ws: u64) -> Vec<Entry> {
        self.conn.send(&ToServer::Chat { workspace: Some(ws) });
        loop {
            match self.conn.until(|m| matches!(m, ToClient::Transcript { .. } | ToClient::Error { .. })) {
                ToClient::Transcript { workspace, entries, .. } if workspace == ws => return entries,
                ToClient::Error { message } => panic!("{message}"),
                _ => {}
            }
        }
    }

    /// Requests are handled in order: a reply to an earlier one comes first.
    fn no_reply_before_the_transcript(&mut self, ws: u64) -> Vec<Entry> {
        self.conn.send(&ToServer::Chat { workspace: Some(ws) });
        loop {
            match self.conn.until(|m| matches!(m, ToClient::Transcript { .. } | ToClient::Unqueued { .. } | ToClient::Error { .. })) {
                ToClient::Transcript { workspace, entries, .. } if workspace == ws => return entries,
                ToClient::Transcript { .. } => {}
                reply => panic!("{reply:?}"),
            }
        }
    }

    fn prompt(&mut self, ws: u64, text: &str) {
        self.conn.send(&ToServer::Prompt { workspace: ws, text: text.into(), images: vec![], files: vec![] });
    }

    /// The entries and chat states seen until the turn has ended and the chat left working.
    fn turn(&mut self, ws: u64) -> (Vec<Entry>, Vec<ChatInfo>) {
        let (mut entries, mut statuses): (_, Vec<ChatInfo>) = (vec![], vec![]);
        let started = Instant::now();
        loop {
            assert!(started.elapsed() < Duration::from_secs(10), "no end of turn: {entries:?} {statuses:?}");
            match self.conn.next() {
                common::Got::Message(ToClient::ChatEntry { workspace, entry }) if workspace == ws => entries.push(entry),
                common::Got::Message(ToClient::Chats { list, .. }) => statuses.extend(list.into_iter().filter(|c| c.workspace == ws)),
                _ => {}
            }
            let ended = matches!(entries.last(), Some(Entry::Ended { .. }));
            if ended && statuses.last().is_some_and(|c| !matches!(c.status, ChatStatus::Working | ChatStatus::Waiting)) {
                return (entries, statuses);
            }
        }
    }

    fn upgrade(&mut self) {
        common::upgrade(&mut self.conn, &self.state);
        self.upgraded();
    }

    fn upgraded(&mut self) {
        let ToClient::Hello { exe, .. } = self.conn.until(|m| matches!(m, ToClient::Hello { .. })) else { unreachable!() };
        assert!(exe.ends_with("newer-pulpo"), "not upgraded: {}", exe.display());
    }

    fn pids(&self) -> Vec<String> {
        self.agent_log().lines().filter(|l| l.starts_with("pid ")).map(Into::into).collect()
    }

    fn agent_log(&self) -> String {
        std::fs::read_to_string(self.state.join("fake-agent.log")).unwrap_or_default()
    }
}

/// Pids get reused: only a live fake agent or hung `sleep` is still one of ours.
fn ours(pid: &str) -> bool {
    let comm = std::process::Command::new("ps").args(["-o", "comm=", "-p", pid]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    matches!(comm.rsplit('/').next(), Some("fake-agent" | "sleep"))
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        for pid in self.pids().iter().map(|p| &p[4..]).filter(|p| ours(p)) {
            let _ = std::process::Command::new("kill").args(["-9", pid]).stderr(std::process::Stdio::null()).status();
        }
        let _ = std::fs::remove_dir_all(&self.state);
    }
}

fn served() -> (Served, u64) {
    let state = common::state();
    common::agents_toml(&state, &[("FAKE_AGENT_LOG", &state.join("fake-agent.log").display().to_string())]);
    let mut served = Served::start(state);
    let ws = served.folder(Some("Fake"));
    (served, ws)
}

fn quiet(c: &ChatInfo) -> bool {
    c.status == ChatStatus::Quiet && c.session.is_some()
}

#[test]
fn a_new_workspace_gets_a_chat_that_answers() {
    let (mut s, ws) = served();
    let chat = s.chat(ws, |c| quiet(c) && !c.commands.is_empty());
    assert_eq!(chat.agent, "Fake");
    assert_eq!(chat.commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["review"]);
    assert_eq!(s.show(ws), []);
    s.prompt(ws, "hello");
    let (entries, chats) = s.turn(ws);
    let statuses: Vec<ChatStatus> = chats.iter().map(|c| c.status).collect();
    assert_eq!(
        Transcript::from_entries(&entries).items,
        [
            Item::User { text: "hello".into(), images: vec![], files: vec![] },
            Item::Agent { markdown: "echo: hello".into() },
            Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None }
        ]
    );
    assert!(statuses.contains(&ChatStatus::Working), "{statuses:?}");
    assert_eq!(statuses.last(), Some(&ChatStatus::ToRead));
    s.conn.send(&ToServer::ChatSeen { workspace: ws });
    s.chat(ws, |c| c.status == ChatStatus::Quiet);
    let mode = |path: &str| std::fs::metadata(s.state.join("state/pulpo/chats").join(path)).unwrap().permissions().mode() & 0o777;
    let ws = ws.to_string();
    assert_eq!([mode(""), mode(&ws), mode(&format!("{ws}/chat.json")), mode(&format!("{ws}/agent.log"))], [0o700, 0o700, 0o600, 0o600]);
}

#[test]
fn prompts_wait_for_start_and_for_the_turn() {
    let (mut s, ws) = served();
    s.prompt(ws, "wait");
    s.prompt(ws, "second");
    s.chat(ws, |c| c.queued == 1 && c.queue.iter().map(|q| q.text.as_str()).eq(["second"]) && c.status == ChatStatus::Working);
    s.conn.send(&ToServer::Cancel { workspace: ws });
    s.chat(ws, |c| c.queued == 0 && c.status == ChatStatus::ToRead);
    assert_eq!(
        Transcript::from_entries(&s.show(ws)).items,
        [
            user("wait"),
            Item::Ended { stop_reason: Some(acp::StopReason::Cancelled), error: None },
            user("second"),
            Item::Agent { markdown: "echo: second".into() },
            Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None }
        ]
    );
}

#[test]
fn a_reset_keeps_the_pickers_and_gives_a_prompt_to_the_new_agent() {
    let (mut s, ws) = served();
    let first = s.chat(ws, |c| quiet(c) && !c.options.is_empty());
    s.show(ws);
    s.conn.send(&ToServer::NewSession { workspace: ws });
    s.prompt(ws, "hello");
    let (entries, chats) = s.turn(ws);
    let starting: Vec<&ChatInfo> = chats.iter().filter(|c| c.status == ChatStatus::Starting).collect();
    assert!(!starting.is_empty() && starting.iter().all(|c| !c.options.is_empty() && c.modes.is_some()), "{chats:?}");
    assert_ne!(chats.last().unwrap().session, first.session);
    assert!(Transcript::from_entries(&entries).items.contains(&Item::Agent { markdown: "echo: hello".into() }), "{entries:?}");
}

#[test]
fn background_work_shows_until_it_ends() {
    let (mut s, ws) = served();
    s.prompt(ws, "background");
    s.chat(ws, |c| c.status == ChatStatus::ToRead && c.tasks == ["Build the app"]);
    s.prompt(ws, "settle");
    s.chat(ws, |c| c.status == ChatStatus::ToRead && c.tasks.is_empty());
    assert!(!Transcript::from_entries(&s.show(ws)).items.iter().any(|i| matches!(i, Item::Agent { .. })), "the tasks stay out of the transcript");
}

#[test]
fn a_subagent_shows_as_a_tool_call_and_in_the_background_until_it_ends() {
    let (mut s, ws) = served();
    let options = s.chat(ws, |c| quiet(c) && !c.options.is_empty()).options;
    s.prompt(ws, "subagent");
    let chat = s.chat(ws, |c| c.status == ChatStatus::ToRead && c.tasks == ["Review the change"]);
    assert_eq!(chat.options, options, "a subagent's options are its own");
    s.prompt(ws, "settle");
    s.chat(ws, |c| c.status == ChatStatus::ToRead && c.tasks.is_empty());
    let said = vec![acp::ToolCallContent::from("Looks good.".to_string())];
    let items = Transcript::from_entries(&s.show(ws)).items;
    let card = Item::Tool { id: "c1".into(), title: "Review the change".into(), kind: acp::ToolKind::Think, status: acp::ToolCallStatus::Completed, content: said };
    assert_eq!(items[1..4], [card, Item::Tool { id: "c1-t1".into(), title: "git diff".into(), kind: acp::ToolKind::Execute, status: acp::ToolCallStatus::Completed, content: vec![] }, Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None }]);
}

#[test]
fn a_subagent_the_agent_takes_down_with_it_fails() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "subagent");
    s.chat(ws, |c| c.tasks == ["Review the change"]);
    s.prompt(ws, "crash");
    s.chat(ws, |c| c.tasks.is_empty());
    let items = Transcript::from_entries(&s.show(ws)).items;
    assert!(items.iter().any(|i| matches!(i, Item::Tool { id, status: acp::ToolCallStatus::Failed, .. } if id == "c1")), "{items:?}");
}

fn user(text: &str) -> Item {
    Item::User { text: text.into(), images: vec![], files: vec![] }
}

#[test]
fn a_removed_prompt_is_never_sent_nor_recorded() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    s.prompt(ws, "second");
    let id = s.chat(ws, |c| c.queue.len() == 1).queue[0].id;
    s.conn.send(&ToServer::Unqueue { workspace: ws, id, edit: false });
    s.chat(ws, |c| c.queue.is_empty() && c.queued == 0 && c.status == ChatStatus::Working);
    s.conn.send(&ToServer::Cancel { workspace: ws });
    s.chat(ws, |c| c.status == ChatStatus::ToRead);
    assert_eq!(Transcript::from_entries(&s.show(ws)).items, [user("wait"), Item::Ended { stop_reason: Some(acp::StopReason::Cancelled), error: None }]);
}

#[test]
fn a_prompt_sent_now_joins_the_running_turn() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    s.prompt(ws, "second");
    s.prompt(ws, "third");
    let id = s.chat(ws, |c| c.queue.len() == 2).queue[1].id;
    s.conn.send(&ToServer::SendNow { workspace: ws, id });
    s.chat(ws, |c| c.queue.is_empty() && c.status == ChatStatus::ToRead);
    let ended = || Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None };
    assert_eq!(
        Transcript::from_entries(&s.show(ws)).items,
        [user("wait"), user("third"), Item::Agent { markdown: "steered: third".into() }, ended(), user("second"), Item::Agent { markdown: "echo: second".into() }, ended()]
    );
}

#[test]
fn a_prompt_the_turn_refuses_stops_it_and_goes_next_once() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    s.prompt(ws, "refuse");
    let id = s.chat(ws, |c| c.queue.len() == 1).queue[0].id;
    s.conn.send(&ToServer::SendNow { workspace: ws, id });
    s.chat(ws, |c| c.queue.is_empty() && c.status == ChatStatus::ToRead);
    assert_eq!(
        Transcript::from_entries(&s.show(ws)).items,
        [
            user("wait"),
            user("refuse"),
            Item::Ended { stop_reason: Some(acp::StopReason::Cancelled), error: None },
            Item::Agent { markdown: "echo: refuse".into() },
            Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None }
        ]
    );
}

#[test]
fn a_prompt_sent_now_as_the_turn_ends_goes_next_without_cancelling_another() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    s.prompt(ws, "late");
    s.prompt(ws, "second");
    let id = s.chat(ws, |c| c.queue.len() == 2).queue[0].id;
    s.conn.send(&ToServer::SendNow { workspace: ws, id });
    s.chat(ws, |c| c.queue.is_empty() && c.status == ChatStatus::ToRead);
    let ended = || Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None };
    assert_eq!(
        Transcript::from_entries(&s.show(ws)).items,
        [user("wait"), user("late"), ended(), Item::Agent { markdown: "echo: late".into() }, ended(), user("second"), Item::Agent { markdown: "echo: second".into() }, ended()]
    );
}

#[test]
fn a_prompt_sent_now_cancels_the_turn_and_goes_first() {
    let (mut s, ws) = served();
    common::agents_toml(&s.state, &[("FAKE_AGENT_NO_STEER", "1")]);
    s.restart();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    s.prompt(ws, "second");
    s.prompt(ws, "third");
    let id = s.chat(ws, |c| c.queue.len() == 2).queue[1].id;
    s.conn.send(&ToServer::SendNow { workspace: ws, id });
    s.chat(ws, |c| c.queue.is_empty() && c.status == ChatStatus::ToRead);
    let echo = |text: &str| [user(text), Item::Agent { markdown: format!("echo: {text}") }, Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None }];
    let mut expected = vec![user("wait"), Item::Ended { stop_reason: Some(acp::StopReason::Cancelled), error: None }];
    expected.extend(echo("third").into_iter().chain(echo("second")));
    assert_eq!(Transcript::from_entries(&s.show(ws)).items, expected);
}

#[test]
fn a_prompt_taken_back_to_edit_returns_whole_and_only_once() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    let image = Image { mime: "image/png".into(), data: "AA==".into() };
    s.conn.send(&ToServer::Prompt { workspace: ws, text: "second".into(), images: vec![image.clone()], files: vec!["src/main.rs".into()] });
    let queued = s.chat(ws, |c| c.queue.len() == 1).queue.remove(0);
    assert_eq!((queued.text.as_str(), &queued.files[..], queued.images), ("second", &[PathBuf::from("src/main.rs")][..], 1));
    s.conn.send(&ToServer::Unqueue { workspace: ws, id: queued.id, edit: true });
    let back = s.conn.until(|m| matches!(m, ToClient::Unqueued { .. }));
    assert_eq!(back, ToClient::Unqueued { workspace: ws, text: "second".into(), files: vec!["src/main.rs".into()], images: vec![image] });
    s.conn.send(&ToServer::Unqueue { workspace: ws, id: queued.id, edit: true });
    s.no_reply_before_the_transcript(ws);
}

#[test]
fn taking_back_a_prompt_already_sent_does_nothing() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    s.prompt(ws, "second");
    let id = s.chat(ws, |c| c.queue.len() == 1).queue[0].id;
    s.conn.send(&ToServer::Cancel { workspace: ws });
    s.chat(ws, |c| c.status == ChatStatus::ToRead && c.queue.is_empty());
    s.conn.send(&ToServer::Unqueue { workspace: ws, id, edit: true });
    let items = Transcript::from_entries(&s.no_reply_before_the_transcript(ws)).items;
    assert_eq!(items[2..], [user("second"), Item::Agent { markdown: "echo: second".into() }, Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None }]);
}

#[test]
fn the_transcript_survives_a_restart() {
    let (mut s, ws) = served();
    let before = s.chat(ws, quiet);
    s.show(ws);
    s.prompt(ws, "hello");
    s.turn(ws);
    let entries = s.show(ws);
    assert_eq!(entries.len(), 4, "{entries:?}");
    s.restart();
    let after = s.chat(ws, quiet);
    assert_eq!(after.session, before.session);
    assert_eq!(s.show(ws), entries);
    assert!(s.agent_log().lines().any(|l| l == "session/load"), "{}", s.agent_log());
}

#[test]
fn a_missing_agent_shows_its_error_and_retries() {
    let state = common::state();
    std::fs::create_dir_all(state.join("config/pulpo")).unwrap();
    std::fs::write(state.join("config/pulpo/agents.toml"), "[[agent]]\nname = \"Fake\"\ncommand = \"/nonexistent/agent\"\n").unwrap();
    let mut s = Served::start(state);
    let ws = s.folder(Some("Fake"));
    let failed = s.chat(ws, |c| c.status == ChatStatus::Failed);
    assert!(failed.error.as_deref().is_some_and(|e| e.contains("/nonexistent/agent")), "{failed:?}");
    common::agents_toml(&s.state, &[]);
    s.conn.send(&ToServer::RetryChat { workspace: ws });
    s.chat(ws, quiet);
}

#[test]
fn an_agent_dying_mid_turn_ends_the_turn() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.show(ws);
    s.prompt(ws, "crash");
    let (entries, chats) = s.turn(ws);
    assert!(matches!(entries.last(), Some(Entry::Ended { error: Some(_), .. })), "{entries:?}");
    let failed = chats.into_iter().last().filter(|c| c.status == ChatStatus::Failed).unwrap_or_else(|| s.chat(ws, |c| c.status == ChatStatus::Failed));
    assert!(failed.error.as_deref().is_some_and(|e| e.contains("boom")), "{failed:?}");
}

#[test]
fn deleting_a_workspace_stops_its_agent() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    let pid = s.agent_log().lines().next().and_then(|l| l.strip_prefix("pid ")).unwrap().to_string();
    s.prompt(ws, "wait");
    s.chat(ws, |c| c.status == ChatStatus::Working);
    s.conn.send(&ToServer::Delete { id: ws });
    let folder = s.state.join(format!("state/pulpo/chats/{ws}"));
    let alive = || std::process::Command::new("kill").args(["-0", &pid]).stderr(std::process::Stdio::null()).status().unwrap().success();
    let started = Instant::now();
    while (alive() || folder.exists()) && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(), "the agent outlived its workspace");
    assert!(!folder.exists(), "the chat folder outlived its workspace");
}

#[test]
fn a_stale_answer_is_ignored() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.conn.send(&ToServer::Answer { workspace: ws, request: 999, option: None });
    s.show(ws);
    s.prompt(ws, "hello");
    let (_, chats) = s.turn(ws);
    assert_eq!(chats.last().map(|c| c.status), Some(ChatStatus::ToRead));
}

#[test]
fn an_upgrade_keeps_the_agent_and_its_session() {
    let (mut s, ws) = served();
    let session = s.chat(ws, quiet).session;
    s.show(ws);
    s.prompt(ws, "hello");
    s.turn(ws);
    let pids = s.pids();
    s.upgrade();
    s.chat(ws, |c| c.status == ChatStatus::ToRead && c.session == session);
    assert_eq!(s.pids(), pids);
    s.show(ws);
    s.prompt(ws, "again");
    s.turn(ws);
    let ended = || Item::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: None };
    assert_eq!(
        Transcript::from_entries(&s.show(ws)).items,
        [user("hello"), Item::Agent { markdown: "echo: hello".into() }, ended(), user("again"), Item::Agent { markdown: "echo: again".into() }, ended()]
    );
}

#[test]
fn an_upgrade_waits_for_a_running_turn() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.prompt(ws, "wait");
    s.conn.send(&ToServer::Upgrade { exe: common::newer_build(&s.state) });
    s.conn.until(|m| matches!(m, ToClient::Chats { upgrade_waiting: 1, .. }));
    std::thread::sleep(Duration::from_secs(1));
    let mut other = common::Conn::open(&common::sock(&s.state));
    let ToClient::Hello { exe, .. } = other.until(|m| matches!(m, ToClient::Hello { .. })) else { unreachable!() };
    assert!(!exe.ends_with("newer-pulpo"), "upgraded during a turn");
    drop(other);
    s.conn.send(&ToServer::Cancel { workspace: ws });
    s.conn.hung_up();
    s.conn = common::Conn::open(&common::sock(&s.state));
    s.upgraded();
}

#[test]
fn a_failed_upgrade_keeps_the_agent() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    let pids = s.pids();
    common::tool(&s.state, "broken", "exit 1");
    s.conn.send(&ToServer::Upgrade { exe: s.state.join("broken") });
    s.conn.until(|m| matches!(m, ToClient::Error { .. }));
    s.show(ws);
    s.prompt(ws, "again");
    let (entries, _) = s.turn(ws);
    assert!(entries.iter().any(|e| format!("{e:?}").contains("again")), "{entries:?}");
    assert_eq!(s.pids(), pids);
}

fn script_agent(head: &str, body: &str) -> (Served, u64) {
    let state = common::state();
    common::tool(&state, "agent", &format!("{head}\necho pid $$ >> {}\n{body}", state.join("fake-agent.log").display()));
    std::fs::create_dir_all(state.join("config/pulpo")).unwrap();
    std::fs::write(state.join("config/pulpo/agents.toml"), format!("[[agent]]\nname = \"Fake\"\ncommand = {:?}\n", state.join("agent").display().to_string())).unwrap();
    let mut served = Served::start(state);
    let ws = served.folder(Some("Fake"));
    (served, ws)
}

#[test]
fn an_upgrade_stops_an_agent_hung_while_starting() {
    let (mut s, ws) = script_agent("trap '' TERM", "exec sleep 600");
    s.chat(ws, |c| c.status == ChatStatus::Starting);
    let wait_for = |s: &Served, n: usize| {
        let started = Instant::now();
        while s.pids().len() < n && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait_for(&s, 1);
    let started = Instant::now();
    s.upgrade();
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    wait_for(&s, 2);
    let hung = s.pids()[0][4..].to_string();
    assert!(!std::process::Command::new("kill").args(["-0", &hung]).stderr(std::process::Stdio::null()).status().unwrap().success(), "the hung agent outlived the upgrade");
}

#[test]
fn prompts_an_agent_never_answers_end_with_an_error() {
    let (mut s, ws) = script_agent("", "sleep 1\nexit 1");
    s.chat(ws, |c| c.status == ChatStatus::Starting);
    s.prompt(ws, "hello");
    s.chat(ws, |c| c.status == ChatStatus::Failed && c.queued == 0);
    s.prompt(ws, "again");
    s.upgrade();
    let not_sent = Entry::Ended { stop_reason: None, error: Some("Not sent: the agent stopped before it could answer.".into()) };
    let prompt = |text: &str| Entry::Prompt { text: text.into(), images: vec![], files: vec![] };
    let entries = s.show(ws);
    assert!(entries.windows(2).any(|w| w == [prompt("hello"), not_sent.clone()]), "{entries:?}");
    assert!(entries.ends_with(&[prompt("again"), not_sent]), "{entries:?}");
}

#[test]
fn the_login_shell_of_an_upgraded_server_holds_no_chat_pipe() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    let fds = s.state.join("fds");
    common::tool(&s.state, "login-shell", &format!("ls /dev/fd > {}\nexec /bin/sh -c \"$4\"", fds.display()));
    s.upgrade();
    s.chat(ws, quiet);
    let clean = std::process::Command::new("/bin/sh").args(["-c", "ls /dev/fd"]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().unwrap();
    assert_eq!(std::fs::read_to_string(&fds).unwrap(), String::from_utf8(clean.stdout).unwrap());
}

#[test]
fn a_broken_agents_toml_fails_until_it_is_fixed() {
    let state = common::state();
    std::fs::create_dir_all(state.join("config/pulpo")).unwrap();
    std::fs::write(state.join("config/pulpo/agents.toml"), "[[agent\n").unwrap();
    let mut s = Served::start(state);
    let ws = s.folder(None);
    let failed = s.chat(ws, |c| c.status == ChatStatus::Failed);
    assert!(failed.error.as_deref().is_some_and(|e| e.contains("can't be read: fix or remove it")), "{failed:?}");
    common::agents_toml(&s.state, &[]);
    s.conn.send(&ToServer::RetryChat { workspace: ws });
    assert_eq!(s.chat(ws, quiet).agent, "Fake");
}

#[test]
fn a_corrupt_workspace_list_keeps_the_chats() {
    let (mut s, ws) = served();
    let session = s.chat(ws, quiet).session;
    let registry = s.state.join("state/pulpo/workspaces.json");
    let good = std::fs::read(&registry).unwrap();
    std::fs::write(&registry, "{").unwrap();
    s.restart();
    s.conn.until(|m| matches!(m, ToClient::Workspaces { .. }));
    assert!(s.state.join(format!("state/pulpo/chats/{ws}/chat.json")).exists());
    std::fs::write(&registry, good).unwrap();
    s.restart();
    s.chat(ws, |c| quiet(c) && c.session == session);
}

#[test]
fn a_pending_permission_is_answered_when_its_agent_stops() {
    let (mut s, ws) = served();
    let session = s.chat(ws, quiet).session;
    s.prompt(ws, "ask");
    s.chat(ws, |c| c.status == ChatStatus::Waiting);
    s.conn.send(&ToServer::NewSession { workspace: ws });
    s.chat(ws, |c| c.status == ChatStatus::ToRead && c.session.is_some() && c.session != session);
    let shown = s.show(ws);
    assert!(matches!(shown.first(), Some(Entry::Started { .. })) && !shown.iter().any(|e| matches!(e, Entry::Permission { .. })), "{shown:?}");
    let entries = pulpo_server::transcript::load(&s.state.join(format!("state/pulpo/chats/{ws}/transcript.jsonl"))).unwrap();
    let Some(&Entry::Permission { request, .. }) = entries.iter().find(|e| matches!(e, Entry::Permission { .. })) else { panic!("{entries:?}") };
    assert!(entries.contains(&Entry::Answered { request, option: None }), "{entries:?}");
}

#[test]
fn a_reset_clears_the_chat_before_the_new_session_starts() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.show(ws);
    s.conn.send(&ToServer::NewSession { workspace: ws });
    s.conn.until(|m| matches!(m, ToClient::ChatEntry { entry: Entry::Started { session, .. }, .. } if session.is_empty()));
}

#[test]
fn a_read_only_session_refuses_prompts() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    common::agents_toml(&s.state, &[("FAKE_AGENT_NO_LOAD", "1")]);
    s.restart();
    s.chat(ws, |c| quiet(c) && c.read_only);
    s.prompt(ws, "hello");
    let ToClient::Error { message } = s.conn.until(|m| matches!(m, ToClient::Error { .. })) else { unreachable!() };
    assert_eq!(message, "This session can't be continued here: continue in a new session.");
    assert_eq!(s.show(ws), []);
}

#[test]
fn a_transcript_too_big_for_one_frame_shows_its_newest_entries() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    let line = serde_json::to_string(&Entry::Prompt { text: "x".repeat(1 << 20), images: vec![], files: vec![] }).unwrap() + "\n";
    std::fs::write(s.state.join(format!("state/pulpo/chats/{ws}/transcript.jsonl")), line.repeat(40)).unwrap();
    s.conn.send(&ToServer::Chat { workspace: Some(ws) });
    let ToClient::Transcript { entries, skipped, .. } = s.conn.until(|m| matches!(m, ToClient::Transcript { .. })) else { unreachable!() };
    assert!(skipped > 0 && !entries.is_empty() && entries.len() + skipped == 40, "{} {skipped}", entries.len());
    s.prompt(ws, "hello");
    s.turn(ws);
}

#[test]
fn an_attached_file_reaches_the_agent_by_its_full_path() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    s.show(ws);
    s.conn.send(&ToServer::Prompt { workspace: ws, text: "look".into(), images: vec![], files: vec!["src/main.rs".into()] });
    s.turn(ws);
    let uri = s.agent_log().lines().find_map(|l| l.strip_prefix("uri ")).map(String::from);
    assert_eq!(uri, Some(format!("file://{}/src/main.rs", s.state.join("code/shop").display())));
}

#[test]
fn an_agent_gets_the_environment_of_its_workspace_terminals() {
    let (mut s, ws) = served();
    s.chat(ws, quiet);
    assert!(s.agent_log().lines().any(|l| l.starts_with("tab ")), "{}", s.agent_log());
}

#[test]
fn a_nested_server_starts_a_chat_only_once_an_app_shows_it() {
    let state = common::state();
    common::agents_toml(&state, &[("FAKE_AGENT_LOG", &state.join("fake-agent.log").display().to_string())]);
    let server = common::serve_command(&state, &std::env::var("PATH").unwrap_or_default()).env("PULPO_TAB", "1-1").spawn().unwrap();
    let conn = common::Conn::open(&state.join("state/pulpo/server-nested/sock"));
    let mut s = Served { state, server, conn };
    let ws = s.folder(Some("Fake"));
    std::thread::sleep(Duration::from_secs(1));
    assert!(s.pids().is_empty(), "{}", s.agent_log());
    s.show(ws);
    s.chat(ws, quiet);
}

#[test]
fn a_turn_while_an_upgrade_waits_brings_back_the_chats_it_stopped() {
    let state = common::state();
    let log = state.join("fake-agent.log");
    common::tool(&state, "hung", &format!("trap '' TERM\necho pid $$ >> {}\nexec sleep 600", log.display()));
    std::fs::create_dir_all(state.join("config/pulpo")).unwrap();
    let (fake, hung) = (common::fake_agent().display().to_string(), state.join("hung").display().to_string());
    let toml = format!("[[agent]]\nname = \"Fake\"\ncommand = {fake:?}\nenv = {{ FAKE_AGENT_LOG = {:?} }}\n\n[[agent]]\nname = \"Hung\"\ncommand = {hung:?}\n", log.display().to_string());
    std::fs::write(state.join("config/pulpo/agents.toml"), toml).unwrap();
    let mut s = Served::start(state);
    let ws = s.folder(Some("Fake"));
    let repo = s.state.join("code/other");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "-q"]);
    s.conn.send(&ToServer::Create { repo, name: String::new(), branch: None, isolated: false, agent: Some("Hung".into()) });
    let ToClient::Workspaces { list } = s.conn.until(|m| matches!(m, ToClient::Workspaces { list } if list.len() == 2)) else { unreachable!() };
    let other = list.iter().map(|w| w.id).max().unwrap();
    let starting = |list: &[ChatInfo]| list.iter().any(|c| c.workspace == other && c.status == ChatStatus::Starting);
    s.conn.until(|m| matches!(m, ToClient::Chats { list, .. } if starting(list) && list.iter().any(|c| c.workspace == ws && quiet(c))));
    let pids = |s: &Served, n: usize| {
        let started = Instant::now();
        while s.pids().len() < n && started.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        s.pids().len()
    };
    assert_eq!(pids(&s, 2), 2, "{}", s.agent_log());
    s.prompt(ws, "wait");
    s.conn.send(&ToServer::Upgrade { exe: common::newer_build(&s.state) });
    s.conn.until(|m| matches!(m, ToClient::Chats { upgrade_waiting: 1, .. }));
    s.conn.send(&ToServer::Cancel { workspace: ws });
    s.chat(ws, |c| c.status == ChatStatus::ToRead);
    s.prompt(ws, "wait");
    assert_eq!(pids(&s, 3), 3, "the stopped chat did not start again: {}", s.agent_log());
    s.conn.send(&ToServer::Cancel { workspace: ws });
    s.conn.hung_up();
    s.conn = common::Conn::open(&common::sock(&s.state));
    s.upgraded();
    assert_eq!(pids(&s, 4), 4, "the upgraded server starts the hung agent again: {}", s.agent_log());
}
