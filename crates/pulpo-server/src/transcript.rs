use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::acp;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Entry {
    Started { agent: String, session: String },
    Prompt { text: String, images: Vec<Image>, files: Vec<PathBuf> },
    Update { update: acp::SessionUpdate },
    Permission { request: u64, tool_call: acp::ToolCallUpdate, options: Vec<acp::PermissionOption> },
    Answered { request: u64, option: Option<String> },
    Ended { stop_reason: Option<acp::StopReason>, error: Option<String> },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub mime: String,
    pub data: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    User { text: String, images: Vec<Image>, files: Vec<PathBuf> },
    Agent { markdown: String },
    Thought { text: String },
    Tool { id: String, title: String, kind: acp::ToolKind, status: acp::ToolCallStatus, content: Vec<acp::ToolCallContent> },
    Plan { entries: Vec<acp::PlanEntry> },
    Permission { request: u64, title: String, options: Vec<acp::PermissionOption>, answer: Option<Option<String>> },
    Ended { stop_reason: Option<acp::StopReason>, error: Option<String> },
    Session { agent: String },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    Appended,
    Updated(usize),
    Reset,
    None,
}

#[derive(Default)]
pub struct Transcript {
    pub items: Vec<Item>,
    tools: HashMap<String, usize>,
    plan_id: Option<String>,
}

impl Transcript {
    pub fn from_entries(entries: &[Entry]) -> Self {
        let mut transcript = Self::default();
        for entry in entries {
            transcript.apply(entry);
        }
        transcript
    }

    pub fn apply(&mut self, entry: &Entry) -> Change {
        match entry {
            Entry::Started { agent, .. } => {
                *self = Self { items: vec![Item::Session { agent: agent.clone() }], ..Self::default() };
                Change::Reset
            }
            Entry::Prompt { text, images, files } => {
                self.push(Item::User { text: text.clone(), images: images.clone(), files: files.clone() })
            }
            Entry::Update { update } => self.update(update),
            Entry::Permission { request, tool_call, options } => self.push(Item::Permission {
                request: *request,
                title: tool_call.fields.title.clone().or_else(|| self.tool_title(&tool_call.tool_call_id.to_string())).unwrap_or_default(),
                options: options.clone(),
                answer: None,
            }),
            Entry::Answered { request, option } => {
                let found = self.items.iter().rposition(|i| matches!(i, Item::Permission { request: r, .. } if r == request));
                let Some(at) = found else { return Change::None };
                if let Item::Permission { answer, .. } = &mut self.items[at] {
                    *answer = Some(option.clone());
                }
                Change::Updated(at)
            }
            Entry::Ended { stop_reason, error } => self.push(Item::Ended { stop_reason: *stop_reason, error: error.clone() }),
        }
    }

    fn push(&mut self, item: Item) -> Change {
        self.items.push(item);
        Change::Appended
    }

    fn update(&mut self, update: &acp::SessionUpdate) -> Change {
        use acp::SessionUpdate as U;
        match update {
            U::AgentMessageChunk(chunk) => self.extend(&text_of(&chunk.content), true),
            U::AgentThoughtChunk(chunk) => self.extend(&text_of(&chunk.content), false),
            U::ToolCall(call) => {
                self.tools.insert(call.tool_call_id.to_string(), self.items.len());
                self.push(Item::Tool {
                    id: call.tool_call_id.to_string(),
                    title: call.title.clone(),
                    kind: call.kind,
                    status: call.status,
                    content: call.content.clone(),
                })
            }
            U::ToolCallUpdate(change) => {
                let Some(&at) = self.tools.get(&change.tool_call_id.to_string()) else { return Change::None };
                let Item::Tool { title, kind, status, content, .. } = &mut self.items[at] else { return Change::None };
                let fields = &change.fields;
                if let Some(v) = &fields.title {
                    *title = v.clone();
                }
                if let Some(v) = fields.kind {
                    *kind = v;
                }
                if let Some(v) = fields.status {
                    *status = v;
                }
                if let Some(v) = &fields.content {
                    *content = v.clone();
                }
                Change::Updated(at)
            }
            U::Plan(plan) => self.set_plan(plan.entries.clone(), None),
            U::PlanUpdate(update) => match &update.plan {
                acp::PlanUpdateContent::Items(items) => self.set_plan(items.entries.clone(), Some(items.plan_id.to_string())),
                _ => Change::None,
            },
            U::PlanRemoved(removed) => {
                if self.plan_id.as_deref() != Some(removed.plan_id.to_string().as_str()) {
                    return Change::None;
                }
                self.plan_id = None;
                let Some(at) = self.items.iter().rposition(|i| matches!(i, Item::Plan { .. })) else { return Change::None };
                self.items.remove(at);
                self.tools.retain(|_, i| *i != at);
                self.tools.values_mut().filter(|i| **i > at).for_each(|i| *i -= 1);
                Change::Reset
            }
            _ => Change::None,
        }
    }

    fn extend(&mut self, text: &str, agent: bool) -> Change {
        match (self.items.last_mut(), agent) {
            (Some(Item::Agent { markdown }), true) => markdown.push_str(text),
            (Some(Item::Thought { text: thought }), false) => thought.push_str(text),
            _ if agent => return self.push(Item::Agent { markdown: text.into() }),
            _ => return self.push(Item::Thought { text: text.into() }),
        }
        Change::Updated(self.items.len() - 1)
    }

    fn tool_title(&self, id: &str) -> Option<String> {
        match self.items.get(*self.tools.get(id)?)? {
            Item::Tool { title, .. } => Some(title.clone()),
            _ => None,
        }
    }

    fn set_plan(&mut self, entries: Vec<acp::PlanEntry>, id: Option<String>) -> Change {
        self.plan_id = id;
        match self.items.last_mut() {
            Some(Item::Plan { entries: last }) => {
                *last = entries;
                Change::Updated(self.items.len() - 1)
            }
            _ => self.push(Item::Plan { entries }),
        }
    }
}

fn text_of(block: &acp::ContentBlock) -> String {
    match block {
        acp::ContentBlock::Text(t) => t.text.clone(),
        acp::ContentBlock::Image(_) => "[image]".into(),
        acp::ContentBlock::ResourceLink(l) => format!("[{}]({})", l.name, l.uri),
        _ => "[attachment]".into(),
    }
}

pub fn append(file: &Path, entry: &Entry) -> io::Result<()> {
    let mut line = serde_json::to_vec(entry)?;
    line.push(b'\n');
    let mut open = OpenOptions::new().create(true).read(true).append(true).mode(0o600).open(file)?;
    let len = open.metadata()?.len();
    let mut last = [b'\n'];
    if len > 0 {
        open.read_exact_at(&mut last, len - 1)?;
    }
    if last[0] != b'\n' {
        line.insert(0, b'\n');
    }
    open.write_all(&line)
}

pub fn load(file: &Path) -> io::Result<Vec<Entry>> {
    let raw = read(file)?;
    Ok(parse(file, &lines(&raw)))
}

/// The entries of the last session that fit `max_bytes`, newest kept, and how many older ones of it are left out.
pub fn tail(file: &Path, max_bytes: usize) -> io::Result<(Vec<Entry>, usize)> {
    let raw = read(file)?;
    let lines = lines(&raw);
    // The tag is serialized first, and a newline inside a JSON string is escaped.
    let start = lines.iter().rposition(|(_, line)| line.starts_with(br#"{"type":"started""#)).unwrap_or(0);
    let mut used = 0;
    let kept = lines[start..]
        .iter()
        .rev()
        .take_while(|(_, line)| {
            used += line.len() + 1;
            used <= max_bytes
        })
        .count();
    Ok((parse(file, &lines[lines.len() - kept..]), lines.len() - start - kept))
}

fn read(file: &Path) -> io::Result<Vec<u8>> {
    match fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        read => read,
    }
}

/// Numbered, without a torn last line: the server can stop halfway through writing one.
fn lines(raw: &[u8]) -> Vec<(usize, &[u8])> {
    let mut lines: Vec<_> = raw.split(|b| *b == b'\n').enumerate().filter(|(_, l)| !l.is_empty()).collect();
    if lines.last().is_some_and(|(_, line)| serde_json::from_slice::<serde::de::IgnoredAny>(line).is_err()) {
        lines.pop();
    }
    lines
}

fn parse(file: &Path, lines: &[(usize, &[u8])]) -> Vec<Entry> {
    lines.iter().filter_map(|(at, line)| serde_json::from_slice(line).inspect_err(|e| eprintln!("{}: skipping unreadable line {}: {e}", file.display(), at + 1)).ok()).collect()
}

pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};

    fn update(value: serde_json::Value) -> Entry {
        Entry::Update { update: from_value(value).unwrap() }
    }

    fn chunk(text: &str) -> Entry {
        update(json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}))
    }

    fn prompt(text: &str) -> Entry {
        Entry::Prompt { text: text.into(), images: vec![], files: vec![] }
    }

    fn option() -> acp::PermissionOption {
        from_value(json!({"optionId": "allow", "name": "Allow", "kind": "allow_once"})).unwrap()
    }

    #[test]
    fn agent_chunks_merge_into_one_message() {
        let mut t = Transcript::default();
        assert_eq!(t.apply(&chunk("Hel")), Change::Appended);
        assert_eq!(t.apply(&chunk("lo")), Change::Updated(0));
        assert_eq!(t.items, vec![Item::Agent { markdown: "Hello".into() }]);
    }

    #[test]
    fn a_prompt_starts_a_new_agent_message() {
        let t = Transcript::from_entries(&[chunk("a"), prompt("q"), chunk("b")]);
        assert!(matches!(t.items.as_slice(), [Item::Agent { .. }, Item::User { .. }, Item::Agent { .. }]));
    }

    #[test]
    fn tool_updates_merge_by_id() {
        let call = update(json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read", "kind": "read", "status": "pending"}));
        let done = update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
            "content": [{"type": "content", "content": {"type": "text", "text": "ok"}}]}));
        let unknown = update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "nope", "status": "failed"}));
        let mut t = Transcript::from_entries(&[call]);
        assert_eq!(t.apply(&done), Change::Updated(0));
        assert_eq!(t.apply(&unknown), Change::None);
        let [Item::Tool { id, title, status, content, .. }] = t.items.as_slice() else { panic!("{:?}", t.items) };
        assert_eq!((id.as_str(), title.as_str()), ("t1", "Read"));
        assert_eq!(*status, acp::ToolCallStatus::Completed);
        assert_eq!(content.len(), 1);
    }

    #[test]
    fn a_new_plan_replaces_the_last() {
        let plan = |text: &str| update(json!({"sessionUpdate": "plan", "entries": [{"content": text, "priority": "high", "status": "pending"}]}));
        let t = Transcript::from_entries(&[plan("one"), plan("two")]);
        let [Item::Plan { entries }] = t.items.as_slice() else { panic!("{:?}", t.items) };
        assert_eq!(entries[0].content, "two");
    }

    #[test]
    fn answers_close_their_permission() {
        let ask = Entry::Permission {
            request: 7,
            tool_call: from_value(json!({"toolCallId": "t1", "title": "Run ls"})).unwrap(),
            options: vec![option()],
        };
        let answer = Entry::Answered { request: 7, option: Some("allow".into()) };
        let mut t = Transcript::from_entries(&[ask]);
        assert_eq!(t.apply(&answer), Change::Updated(0));
        let [Item::Permission { title, answer, .. }] = t.items.as_slice() else { panic!("{:?}", t.items) };
        assert_eq!(title, "Run ls");
        assert_eq!(*answer, Some(Some("allow".to_string())));
    }

    #[test]
    fn a_torn_last_line_is_skipped() {
        let dir = crate::scratch("transcript-torn");
        let file = dir.join("chat.jsonl");
        append(&file, &prompt("one")).unwrap();
        append(&file, &prompt("two")).unwrap();
        let mut raw = std::fs::read(&file).unwrap();
        raw.extend_from_slice(br#"{"type":"pro"#);
        std::fs::write(&file, raw).unwrap();
        assert_eq!(load(&file).unwrap(), vec![prompt("one"), prompt("two")]);
        assert!(load(&dir.join("missing.jsonl")).unwrap().is_empty());
    }

    #[test]
    fn appending_after_a_torn_line_keeps_the_new_entry() {
        let dir = crate::scratch("transcript-glue");
        let file = dir.join("chat.jsonl");
        append(&file, &prompt("one")).unwrap();
        append(&file, &prompt("two")).unwrap();
        let mut raw = std::fs::read(&file).unwrap();
        raw.extend_from_slice(br#"{"type":"pro"#);
        std::fs::write(&file, raw).unwrap();
        append(&file, &prompt("three")).unwrap();
        assert_eq!(load(&file).unwrap(), vec![prompt("one"), prompt("two"), prompt("three")]);
    }

    #[test]
    fn tail_reads_the_newest_entries_of_the_last_session() {
        let dir = crate::scratch("transcript-tail");
        let file = dir.join("chat.jsonl");
        let started = |session: &str| Entry::Started { agent: "Claude".into(), session: session.into() };
        append(&file, &started("s1")).unwrap();
        append(&file, &prompt("old")).unwrap();
        let mut raw = std::fs::read(&file).unwrap();
        raw.extend_from_slice(b"not json\n");
        std::fs::write(&file, raw).unwrap();
        append(&file, &started("s2")).unwrap();
        append(&file, &prompt("one")).unwrap();
        append(&file, &prompt("two")).unwrap();
        assert_eq!(tail(&file, usize::MAX).unwrap(), (vec![started("s2"), prompt("one"), prompt("two")], 0));
        let two = serde_json::to_vec(&prompt("two")).unwrap().len() + 1;
        assert_eq!(tail(&file, two).unwrap(), (vec![prompt("two")], 2));
        let mut raw = std::fs::read(&file).unwrap();
        raw.extend_from_slice(br#"{"type":"started","ag"#);
        std::fs::write(&file, raw).unwrap();
        assert_eq!(tail(&file, usize::MAX).unwrap().0, vec![started("s2"), prompt("one"), prompt("two")]);
        assert_eq!(tail(&dir.join("missing.jsonl"), usize::MAX).unwrap(), (vec![], 0));
    }

    #[test]
    fn the_latest_permission_with_a_request_id_gets_the_answer() {
        let ask = |title: &str| Entry::Permission {
            request: 1,
            tool_call: from_value(json!({"toolCallId": "t", "title": title})).unwrap(),
            options: vec![],
        };
        let mut t = Transcript::from_entries(&[ask("old"), ask("new")]);
        assert_eq!(t.apply(&Entry::Answered { request: 1, option: None }), Change::Updated(1));
        assert!(matches!(&t.items[0], Item::Permission { answer: None, .. }));
    }

    #[test]
    fn a_permission_without_a_title_takes_its_tool_title() {
        let call = update(json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Read"}));
        let ask = Entry::Permission { request: 1, tool_call: from_value(json!({"toolCallId": "t1"})).unwrap(), options: vec![] };
        let t = Transcript::from_entries(&[call, ask]);
        assert!(matches!(&t.items[1], Item::Permission { title, .. } if title == "Read"));
    }

    #[test]
    fn removing_a_plan_resets_and_keeps_tool_ids_right() {
        let tool = |id: &str| update(json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": id}));
        let plan = update(json!({"sessionUpdate": "plan_update", "plan": {"type": "items", "planId": "p1",
            "entries": [{"content": "x", "priority": "high", "status": "pending"}]}}));
        let remove = |id: &str| update(json!({"sessionUpdate": "plan_removed", "planId": id}));
        let done = update(json!({"sessionUpdate": "tool_call_update", "toolCallId": "b", "status": "completed"}));
        let mut t = Transcript::from_entries(&[tool("a"), plan, tool("b")]);
        assert_eq!(t.apply(&remove("other")), Change::None);
        assert_eq!(t.items.len(), 3);
        assert_eq!(t.apply(&remove("p1")), Change::Reset);
        assert_eq!(t.apply(&done), Change::Updated(1));
        assert!(matches!(&t.items[1], Item::Tool { id, status, .. } if id == "b" && *status == acp::ToolCallStatus::Completed));
    }

    #[test]
    fn a_new_session_starts_the_chat_over() {
        let prompt = |text: &str| Entry::Prompt { text: text.into(), images: vec![], files: vec![] };
        let mut t = Transcript::from_entries(&[prompt("old"), chunk("answer")]);
        assert_eq!(t.apply(&Entry::Started { agent: "Claude".into(), session: "s2".into() }), Change::Reset);
        t.apply(&prompt("new"));
        assert!(matches!(t.items.as_slice(), [Item::Session { .. }, Item::User { text, .. }] if text == "new"));
    }

    #[test]
    fn entries_round_trip_through_json() {
        let entries = vec![
            Entry::Started { agent: "Claude".into(), session: "s1".into() },
            Entry::Prompt { text: "hi".into(), images: vec![Image { mime: "image/png".into(), data: "AA==".into() }], files: vec!["/a/b".into()] },
            chunk("hello"),
            Entry::Permission {
                request: 1,
                tool_call: from_value(json!({"toolCallId": "t1", "title": "Run ls"})).unwrap(),
                options: vec![option()],
            },
            Entry::Answered { request: 1, option: None },
            Entry::Ended { stop_reason: Some(acp::StopReason::EndTurn), error: Some("boom".into()) },
        ];
        for entry in entries {
            let line = serde_json::to_string(&entry).unwrap();
            assert_eq!(serde_json::from_str::<Entry>(&line).unwrap(), entry);
        }
    }

    #[test]
    fn encodes_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
