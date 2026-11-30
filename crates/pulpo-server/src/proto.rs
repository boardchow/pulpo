//! `Hello` and `Upgrade` must never change, so any build can find and upgrade a server from another.

use std::io::{self, Read};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::acp;
use crate::changes::Comment;
use crate::transcript::{Entry, Image};
use crate::workspaces::Workspace;

pub const PROTOCOL: u32 = 5;
const MAX_FRAME: usize = 64 << 20;

const JSON: u8 = 0;
const OUTPUT: u8 = 1;
const INPUT: u8 = 2;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToServer {
    Hello { protocol: u32 },
    Upgrade { exe: PathBuf },
    Create { repo: PathBuf, name: String, branch: Option<String>, isolated: bool, #[serde(default)] agent: Option<String> },
    Delete { id: u64 },
    Rename { id: u64, label: String },
    Spawn { workspace: u64, rows: u16, cols: u16 },
    Run { workspace: u64, terminal: Option<u32>, command: String, rows: u16, cols: u16 },
    Resize { id: u32, rows: u16, cols: u16 },
    Close { id: u32 },
    Watch { ids: Vec<u32> },
    Seen { id: u32 },
    /// Positive scrolls up into history.
    Scroll { id: u32, delta: i32 },
    /// Points are (viewport row, col); a row above the viewport is negative.
    Select { id: u32, kind: SelectKind, start: (i32, u16), end: (i32, u16) },
    ClearSelection { id: u32 },
    Copy { id: u32 },
    /// The chat this app shows.
    Chat { workspace: Option<u64> },
    Prompt { workspace: u64, text: String, images: Vec<Image>, files: Vec<PathBuf> },
    Cancel { workspace: u64 },
    Answer { workspace: u64, request: u64, option: Option<String> },
    SetMode { workspace: u64, mode: String },
    SetOption { workspace: u64, option: String, value: String },
    NewSession { workspace: u64 },
    ChatSeen { workspace: u64 },
    RetryChat { workspace: u64 },
    /// With `edit`, the prompt comes back as `Unqueued` to this app alone.
    Unqueue { workspace: u64, id: u64, edit: bool },
    /// Hands a queued prompt to the running turn, or cancels the turn so it goes next.
    SendNow { workspace: u64, id: u64 },
    /// Replaces the workspace's comments; an empty list removes them.
    Comments { workspace: u64, list: Vec<Comment> },
    WatchPull { workspace: u64, on: bool },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SelectKind {
    Simple,
    Word,
    Line,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToClient {
    Hello { protocol: u32, pid: u32, exe: PathBuf, built: u64 },
    Workspaces { list: Vec<Workspace> },
    Error { message: String },
    Terminals { list: Vec<TermInfo> },
    Spawned { workspace: u64, id: u32 },
    Copied { id: u32, text: String },
    Agents { names: Vec<String> },
    Chats { list: Vec<ChatInfo>, upgrade_waiting: u32 },
    Transcript { workspace: u64, entries: Vec<Entry>, #[serde(default)] skipped: usize },
    ChatEntry { workspace: u64, entry: Entry },
    Unqueued { workspace: u64, text: String, files: Vec<PathBuf>, images: Vec<Image> },
    Comments { workspace: u64, list: Vec<Comment> },
    /// Only workspaces that have a pull request.
    Pulls { list: Vec<PullInfo> },
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ChatStatus {
    Starting,
    Working,
    Waiting,
    ToRead,
    Quiet,
    Failed,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChatInfo {
    pub workspace: u64,
    pub agent: String,
    pub status: ChatStatus,
    pub session: Option<String>,
    pub read_only: bool,
    pub error: Option<String>,
    pub queued: u32,
    #[serde(default)]
    pub queue: Vec<Queued>,
    pub commands: Vec<acp::AvailableCommand>,
    pub modes: Option<acp::SessionModeState>,
    pub options: Vec<acp::SessionConfigOption>,
    /// The agent's CLI command on this session, from `agents.toml`'s `resume`.
    pub resume: Option<String>,
    #[serde(default)]
    pub usage: Option<acp::UsageUpdate>,
    /// What the agent's background work does, while it runs.
    #[serde(default)]
    pub tasks: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Queued {
    pub id: u64,
    pub text: String,
    pub files: Vec<PathBuf>,
    pub images: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Approved,
    ChangesRequested,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    Pending,
    Passing,
    Failing,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PullInfo {
    pub workspace: u64,
    pub number: u64,
    pub url: String,
    pub state: PullState,
    pub review: Option<Review>,
    pub checks: Option<Checks>,
    /// Unresolved review threads, whoever started them.
    pub unresolved: u32,
    /// Every comment and review body, whoever wrote it: a rise is a new comment.
    pub comments: u32,
    /// Feedback goes to the agent.
    pub watching: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TermInfo {
    pub id: u32,
    pub tag: String,
    pub workspace: u64,
    pub title: String,
    pub cwd: PathBuf,
    pub working: bool,
    pub unread: bool,
}

pub enum Frame {
    Json(Vec<u8>),
    Output(u32, Vec<u8>),
    Input(u32, Vec<u8>),
}

pub fn encode(message: &impl Serialize) -> Vec<u8> {
    let json = serde_json::to_vec(message).expect("messages always serialize");
    frame(JSON, &[&json])
}

pub fn output(id: u32, bytes: &[u8]) -> Vec<u8> {
    frame(OUTPUT, &[&id.to_be_bytes(), bytes])
}

pub fn input(id: u32, bytes: &[u8]) -> Vec<u8> {
    frame(INPUT, &[&id.to_be_bytes(), bytes])
}

fn frame(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    let mut out = Vec::with_capacity(5 + len);
    out.extend((len as u32).to_be_bytes());
    out.push(kind);
    for part in parts {
        out.extend(*part);
    }
    out
}

pub fn read_frame(r: &mut impl Read) -> io::Result<Frame> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_be_bytes(head[..4].try_into().expect("4 bytes")) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame of {len} bytes")));
    }
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    let id_and_bytes = |mut payload: Vec<u8>| -> io::Result<(u32, Vec<u8>)> {
        if payload.len() < 4 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "short frame"));
        }
        let bytes = payload.split_off(4);
        Ok((u32::from_be_bytes(payload.try_into().expect("4 bytes")), bytes))
    };
    match head[4] {
        JSON => Ok(Frame::Json(payload)),
        OUTPUT => id_and_bytes(payload).map(|(id, b)| Frame::Output(id, b)),
        INPUT => id_and_bytes(payload).map(|(id, b)| Frame::Input(id, b)),
        kind => Err(io::Error::new(io::ErrorKind::InvalidData, format!("frame kind {kind}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let hello = ToServer::Hello { protocol: PROTOCOL };
        let mut wire = encode(&hello);
        wire.extend(output(7, b"\x1b[31mred"));
        wire.extend(input(3, b""));
        let mut r = &wire[..];
        let Frame::Json(json) = read_frame(&mut r).unwrap() else { panic!() };
        assert_eq!(serde_json::from_slice::<ToServer>(&json).unwrap(), hello);
        assert!(matches!(read_frame(&mut r).unwrap(), Frame::Output(7, b) if b == b"\x1b[31mred"));
        assert!(matches!(read_frame(&mut r).unwrap(), Frame::Input(3, b) if b.is_empty()));
        assert_eq!(read_frame(&mut r).err().unwrap().kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn refuses_bad_frames() {
        let huge = [&(MAX_FRAME as u32 + 1).to_be_bytes()[..], &[JSON]].concat();
        assert_eq!(read_frame(&mut &huge[..]).err().unwrap().kind(), io::ErrorKind::InvalidData);
        assert!(read_frame(&mut &frame(9, &[b"x"])[..]).is_err());
        assert!(read_frame(&mut &frame(OUTPUT, &[b"ab"])[..]).is_err());
    }

    #[test]
    fn hello_keeps_its_shape() {
        assert_eq!(String::from_utf8(serde_json::to_vec(&ToServer::Hello { protocol: 1 }).unwrap()).unwrap(), r#"{"type":"hello","protocol":1}"#);
        assert_eq!(String::from_utf8(serde_json::to_vec(&ToServer::Upgrade { exe: "/x".into() }).unwrap()).unwrap(), r#"{"type":"upgrade","exe":"/x"}"#);
    }
}
