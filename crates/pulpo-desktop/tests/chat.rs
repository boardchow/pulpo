mod common;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use pulpo_server::acp;
use pulpo_server::agents::Agent;
use pulpo_server::chat::{Chat, ChatEvent, Command, Start};
use pulpo_server::transcript::{Entry, Item, Transcript};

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
