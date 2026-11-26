# Slice 3: Chats over ACP Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every workspace gets a native chat with its own ACP agent (Claude for now; Codex and Gemini are later entries in `agents.toml`), run by the server, shown in the main column with Markdown, tool cards, plans, permission cards, command blocks and a composer.

**Architecture:** The server is the ACP client. Each chat is a thread that spawns the agent in the workspace folder and drives an `agent-client-protocol` v1 connection on `smol` over the agent's stdio. The thread turns everything into transcript `Entry` values that the server appends to `chats/<workspace>/transcript.jsonl` and streams to the apps showing that chat. The app folds entries into display items with the same pure `Transcript` code and renders them with gpui-kit's Markdown `TextView` and `MessageScroller`.

**Tech Stack:** Rust 2024, `agent-client-protocol` 5.6.1 (v1 API, no features), `smol` 2, gpui-kit 0.11 (`text::TextView`, `message_scroller`, `input`, `collapsible`, `select`, `attachment`).

**Spec:** `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`: Architecture (chats, "An upgrade waits until every chat is idle"), Agents, Chats (ACP) with "What the chat view shows" and Command blocks, The screen (sidebar dots, top row "Update pending"), Keys (⌘L), Persistence (per chat).

## Global Constraints

- Never depend on gpui directly: `use gpui_kit::*`, components via `gpui_kit::component`. MIT; never copy Zed's GPL code.
- New dependency: `agent-client-protocol = "5.6.1"` in `[workspace.dependencies]`, used by `pulpo-server` only; the app reaches its types through `pulpo_server::acp` (`pub use agent_client_protocol::v1::schema as acp;`). No other new crates: base64 is a 15-line function in `pulpo-server`.
- One UI text size, `theme::text()` (13px); one icon size, `theme::icon_size()` (16px). Monospace only for code-like content (code blocks, tool output, diffs) at 12px. Pulpo Dark colors from `theme.rs`. No animations except spinners.
- Pulpo's words: project, workspace, terminal, files, changes. "Session" only means an agent's session. Never the em dash, in code, UI text, docs or commits.
- Agents keep running for as long as their workspace exists. The agent is fixed for the life of the chat.
- MVP offers no ACP file system or terminal client capabilities.
- Status names and colors: working (blue, glowing), waiting (magenta), to read (magenta), quiet (grey).
- Claude only in this slice (owner, 2026-11-26). The default `agents.toml` holds one agent, Claude: `npx -y @agentclientprotocol/claude-agent-acp` (verified on npm 2026-11-26), `resume = ["claude", "--resume", "{session}"]`. Nothing in the code may name Claude: adding Codex or Gemini later is adding an `[[agent]]` entry. The file's header comment shows the Codex and Gemini entries commented out.
- The server protocol stays backward compatible with the previous build: new request fields are `#[serde(default)]`; `PROTOCOL` becomes 3.
- Every control that has a shortcut shows it in its tooltip (`Tooltip::new(..).action(&Action, None)` or `Button::tooltip_with_action`), e.g. the composer's ⌘L, Send, Stop; terminal tabs and panel buttons already do (owner, 2026-11-26).
- AGENTS.md rules: smallest complete change, zero comments by default, `shortcut:` notes for known limits, `make test` passes.

## Review Focus

1. The agent command is missing, `npx` fails, or the agent exits during start: the chat shows the error with the tail of the agent's stderr and a Retry, and the server keeps running. (Task 4 test `a_missing_agent_shows_its_error_and_retries`.)
2. The agent dies mid-turn with a permission pending: the turn ends with an error entry, the status leaves working, the pending permission is dropped, and a pending upgrade is not blocked forever. (Task 4 test `an_agent_dying_mid_turn_ends_the_turn`.)
3. The workspace is deleted while its agent works: the agent's whole process group is stopped before teardown, no orphan `node` stays. (Task 4 test `deleting_a_workspace_stops_its_agent`.)
4. A prompt arrives before the agent finished starting, or while a turn runs: it waits in the server's queue and is sent in order. (Task 4 test `prompts_wait_for_start_and_for_the_turn`.)
5. An answer to a permission that is gone (answered from another window, turn cancelled): ignored without error. Run on a terminal of another workspace: treated as no terminal. (Task 4 `a_stale_answer_is_ignored`, Task 6 `run_never_types_into_another_workspace`.)

---

## File structure

| File | Responsibility |
|---|---|
| `crates/pulpo-server/src/agents.rs` (new) | `agents.toml`: defaults, load |
| `crates/pulpo-server/src/transcript.rs` (new) | `Entry`, `Transcript` fold, jsonl append/load, `base64` |
| `crates/pulpo-server/src/chat.rs` (new) | one chat: agent process, ACP connection thread, commands in, events out |
| `crates/pulpo-server/src/chats.rs` (new) | the server's chats: start, persist, status, queue, routing, handover |
| `crates/pulpo-server/src/proto.rs` | new requests and messages |
| `crates/pulpo-server/src/server.rs` | wiring: events, requests, upgrade wait, resume, `Run` |
| `crates/pulpo-desktop/src/bin/fake-agent.rs` (new) | scripted ACP agent for tests (plain `serde_json` over stdio) |
| `crates/pulpo-desktop/tests/chat.rs` (new) | end-to-end chat tests through a real server |
| `crates/pulpo-desktop/src/model.rs` | chats, transcript of the shown chat, last terminal per workspace |
| `crates/pulpo-desktop/src/chat_view.rs` (new) | the chat column: items, cards, command blocks |
| `crates/pulpo-desktop/src/composer.rs` (new) | input, `/` and `@` completion, images, pickers, stop |
| `crates/pulpo-desktop/src/shell.rs`, `sidebar.rs`, `new_workspace.rs`, `keys.rs` | placement, status dots, agent picker, ⌘L |

## Shared types (defined in Task 2 and Task 3, used everywhere)

```rust
// pulpo_server::transcript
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
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Image { pub mime: String, pub data: String } // data is base64

// pulpo_server::proto
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ChatStatus { Starting, Working, Waiting, ToRead, Quiet, Failed }

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ChatInfo {
    pub workspace: u64,
    pub agent: String,
    pub status: ChatStatus,
    pub session: Option<String>,
    pub read_only: bool,
    pub error: Option<String>,
    pub queued: u32,
    pub commands: Vec<acp::AvailableCommand>,
    pub modes: Option<acp::SessionModeState>,
    pub options: Vec<acp::SessionConfigOption>,
    /// The agent's CLI command on this session, from `agents.toml`'s `resume`.
    pub resume: Option<String>,
}
```

New `ToServer` variants: `Chat { workspace: Option<u64> }` (the chat this client shows), `Prompt { workspace: u64, text: String, images: Vec<Image>, files: Vec<PathBuf> }`, `Cancel { workspace: u64 }`, `Answer { workspace: u64, request: u64, option: Option<String> }`, `SetMode { workspace: u64, mode: String }`, `SetOption { workspace: u64, option: String, value: String }`, `NewSession { workspace: u64 }`, `ChatSeen { workspace: u64 }`, `RetryChat { workspace: u64 }`, `Run { workspace: u64, terminal: Option<u32>, command: String, rows: u16, cols: u16 }`; `Create` gains `#[serde(default)] agent: Option<String>`.

New `ToClient` variants: `Agents { names: Vec<String> }` (sent after `Hello`), `Chats { list: Vec<ChatInfo>, upgrade_waiting: u32 }` (sent like `Terminals`, when it changes), `Transcript { workspace: u64, entries: Vec<Entry> }` (reply to `Chat`), `ChatEntry { workspace: u64, entry: Entry }` (live, to the clients showing that chat).

---

### Task 1: agents.toml

**Files:**
- Create: `crates/pulpo-server/src/agents.rs`
- Modify: `crates/pulpo-server/src/lib.rs`

**Interfaces:**
- Produces: `pub struct Agent { pub name: String, pub command: String, pub args: Vec<String>, pub env: BTreeMap<String, String>, pub resume: Option<Vec<String>> }` (serde, `env` and `resume` default); `pub fn load() -> anyhow::Result<Vec<Agent>>` reading `paths::config_dir().join("agents.toml")` (`[[agent]]` tables) and writing the defaults there first when the file is missing; `pub fn find(name: &str) -> anyhow::Result<Agent>`; `impl Agent { pub fn resume_command(&self, session: &str) -> Option<String> }` (replaces `{session}`, joins with spaces, shell-quoting arguments that need it).

- [ ] **Step 1: Write the failing tests** in `agents.rs` (use `paths::use_test_root` like other modules):
  - `writes_the_defaults_on_first_load`: `load()` returns names `["Claude"]`, the file now exists and contains the commented Codex and Gemini examples, a second `load()` returns the same.
  - `reads_an_edited_file`: write one `[[agent]]` with `name = "Local"`, `command = "my-agent"`, `env = { A = "1" }`; `load()` returns exactly it.
  - `refuses_a_broken_file`: invalid TOML makes `load()` an `Err` whose message names the file, and the file is left untouched.
  - `fills_the_session_into_the_resume_command`: Claude's default gives `Some("claude --resume abc")`; an agent without `resume` gives `None`.
- [ ] **Step 2:** `cargo test -p pulpo-server agents` fails to compile.
- [ ] **Step 3:** Implement with `toml` (already a dependency). Write the defaults with `write_private`-style tmp + rename.
- [ ] **Step 4:** The four tests pass.
- [ ] **Step 5:** Commit "Add agents.toml with Claude".

### Task 2: Transcript entries and their fold

**Files:**
- Create: `crates/pulpo-server/src/transcript.rs`
- Modify: `Cargo.toml` (workspace dep `agent-client-protocol = "5.6.1"`), `crates/pulpo-server/Cargo.toml`, `crates/pulpo-server/src/lib.rs` (`pub use agent_client_protocol::v1::schema as acp;`)

**Interfaces:**
- Produces: `Entry`, `Image` (above); `pub fn append(file: &Path, entry: &Entry) -> io::Result<()>` (one JSON line, opened append, 0600); `pub fn load(file: &Path) -> io::Result<Vec<Entry>>` (missing file is empty; a torn or unreadable last line is skipped); `pub fn base64(bytes: &[u8]) -> String`;
  ```rust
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
  #[derive(Default)] pub struct Transcript { pub items: Vec<Item>, /* private index of tool ids */ }
  impl Transcript { pub fn apply(&mut self, entry: &Entry) -> Change; pub fn from_entries(entries: &[Entry]) -> Self }
  pub enum Change { Appended, Updated(usize), None }
  ```
  `Change` lets the app remeasure one row instead of all. Updates that are not display items (commands, modes, config options, session info, usage) return `Change::None`. `Plan` replaces the last `Item::Plan` if it is the latest plan, else appends. `PlanUpdate`/`PlanRemoved` edit or drop it.

- [ ] **Step 1: Write the failing tests:**
  - `agent_chunks_merge_into_one_message`: two `AgentMessageChunk` text chunks "Hel", "lo" give one `Item::Agent { markdown: "Hello" }`; the second `apply` returns `Change::Updated(0)`.
  - `a_prompt_starts_a_new_agent_message`: chunk, `Prompt`, chunk give `[Agent, User, Agent]`.
  - `tool_updates_merge_by_id`: `ToolCall` id "t1" pending then `ToolCallUpdate` id "t1" completed with text content gives one `Tool` with status completed and that content; an update for an unknown id is ignored.
  - `a_new_plan_replaces_the_last`: two `Plan` updates with no item between leave one `Plan` with the second's entries.
  - `answers_close_their_permission`: `Permission { request: 7 }` then `Answered { request: 7, option: Some("allow") }` sets `answer: Some(Some("allow"))`.
  - `a_torn_last_line_is_skipped`: file with two good lines and `{"type":"pro` loads two entries.
  - `entries_round_trip_through_json`: every `Entry` variant survives `serde_json` both ways.
  - `encodes_base64`: `base64(b"")=""`, `base64(b"f")="Zg=="`, `base64(b"foobar")="Zm9vYmFy"`.
- [ ] **Step 2:** `cargo test -p pulpo-server transcript` fails.
- [ ] **Step 3:** Implement. Image and resource chunks inside agent messages render as Markdown text (`[image]`, a link to the resource); keep it to text.
- [ ] **Step 4:** Tests pass.
- [ ] **Step 5:** Commit "Add chat transcripts and their fold".

### Task 3: The fake agent and one chat's connection

**Files:**
- Create: `crates/pulpo-desktop/src/bin/fake-agent.rs`, `crates/pulpo-server/src/chat.rs`, `crates/pulpo-desktop/tests/chat.rs` (first tests), extend `crates/pulpo-desktop/tests/common/mod.rs`
- Modify: `crates/pulpo-server/Cargo.toml` (`smol.workspace = true`)

**Interfaces:**
- Consumes: `agents::Agent`, `Entry`, `acp`.
- Produces (in `chat.rs`):
  ```rust
  pub enum Command { Prompt(Vec<acp::ContentBlock>), Cancel, Answer { request: u64, option: Option<String> }, SetMode(String), SetOption { option: String, value: String }, Stop }
  pub enum Start { New, Load(String), Resume(String), Adopt { session: String } }
  pub enum ChatEvent {
      Ready { session: String, read_only: bool, modes: Option<acp::SessionModeState>, options: Vec<acp::SessionConfigOption> },
      Entry(Entry),
      Info(acp::SessionUpdate), // commands, modes, options updates: state, not transcript
      Exited { error: Option<String> },
  }
  pub struct Chat { pub pid: i32, pub stdin: RawFd, pub stdout: RawFd, commands: smol::channel::Sender<Command> }
  impl Chat {
      pub fn spawn(agent: &Agent, cwd: &Path, env: Vec<(String, String)>, log: &Path, start: Start, events: impl Fn(ChatEvent) + Send + 'static) -> io::Result<Chat>;
      pub fn send(&self, command: Command);
  }
  ```
  `spawn` starts the agent with piped stdin/stdout, stderr appended to `log`, in its own process group (like `scripts::run`), then a thread running `smol::block_on` of `agent_client_protocol::Client.v1()` connected over `ByteStreams` of `smol::Unblock` around the two pipes. It sends `initialize` (protocol V1, no fs or terminal capabilities), then per `Start`: `New` sends `session/new` with `cwd`; `Load(id)` sends `session/load` and discards the replayed updates; `Resume(id)` sends `session/resume`; neither available (checked from `agentCapabilities`) yields `Ready { read_only: true }`. Session updates become `ChatEvent::Entry(Entry::Update)` or `ChatEvent::Info`; a permission request becomes `Entry::Permission` with a fresh `request` id, held until its `Answer`; `Prompt` returns `Entry::Ended` with the stop reason; a failed request returns `Entry::Ended { error }`. When the pipe closes it sends `Exited` with the last 20 lines of `log` as the error. `Adopt` is Task 7's.
- Fake agent (`fake-agent` bin, JSON-RPC lines on stdio, no ACP crate): `initialize` answers `agentCapabilities.loadSession` true unless `FAKE_AGENT_NO_LOAD` is set; `session/new` answers `sessionId` `"s-<pid>-<n>"`, modes `default`/`plan`, one select config option `model` (`fast`, `smart`, category model), then notifies `available_commands_update` with `review`; `session/load` answers ok after notifying one replayed `agent_message_chunk` "replayed"; `session/set_mode` and `session/set_config_option` answer and notify `current_mode_update` / `config_option_update`; `session/prompt` by its text: `ask` sends a pending `tool_call` "Run ls" then `session/request_permission` (`allow` allow_once, `reject` reject_once) and on allow completes the tool with text "ok"; `wait` waits for `session/cancel` and answers `cancelled`; `crash` exits 3 after writing "boom" to stderr; `bash` answers a message with a fenced `bash` block `echo hi`; anything else answers `agent_message_chunk` "echo: " then the text, in two chunks; then `end_turn`. Every method name received is appended to `$FAKE_AGENT_LOG` when set.
- Harness: `pub fn fake_agent() -> PathBuf` (`env!("CARGO_BIN_EXE_fake-agent")`) and `pub fn agents_toml(state: &Path, extra_env: &[(&str, &str)])` writing a `Fake` agent into the test config folder.

- [ ] **Step 1: Write the failing test** in `tests/chat.rs`, driving `Chat::spawn` directly with the fake agent and an `mpsc` of events (no server yet):
  - `a_prompt_streams_and_ends`: after `Ready`, `Prompt("hello")` yields entries whose fold is `[Agent { markdown: "echo: hello" }, Ended { stop_reason: Some(EndTurn), .. }]`.
  - `a_permission_waits_for_its_answer`: `Prompt("ask")` yields `Entry::Permission` with two options and no `Ended` within 500 ms; `Answer { option: Some("allow") }` then yields a tool update completed and `Ended`.
  - `cancel_ends_a_turn`: `Prompt("wait")`, `Cancel` yields `Ended { stop_reason: Some(Cancelled) }`.
  - `load_skips_the_replay`: `Start::Load("s-1")` yields `Ready` and no `Entry` containing "replayed"; `$FAKE_AGENT_LOG` lists `session/load`.
  - `no_load_is_read_only`: with `FAKE_AGENT_NO_LOAD=1`, `Start::Load` yields `Ready { read_only: true }`.
- [ ] **Step 2:** `cargo test -p pulpo-desktop --test chat` fails.
- [ ] **Step 3:** Write the fake agent, then `chat.rs`. Read the crate's `examples/yolo_one_shot_client.rs` and `concepts` docs for the v1 builder, `on_receive_notification`, `on_receive_request` and `Responder`.
- [ ] **Step 4:** Tests pass, `make test` passes.
- [ ] **Step 5:** Commit "Drive one ACP chat from the server".

### Task 4: Chats in the server

**Files:**
- Create: `crates/pulpo-server/src/chats.rs`
- Modify: `crates/pulpo-server/src/proto.rs`, `server.rs`, `workspaces.rs` only if a helper is needed; `crates/pulpo-desktop/src/new_workspace.rs` and its tests (the `Create` field); `tests/chat.rs`

**Interfaces:**
- Consumes: Tasks 1-3.
- Produces: the protocol additions listed in Shared types; `pub struct Chats` in `chats.rs` owned by `Server`, with `fn info(&self) -> Vec<ChatInfo>`, `fn idle(&self) -> bool` (no turn, no permission, no queue, nothing starting: Task 7 uses it), `fn stop(&mut self, workspace: u64)` (TERM the process group, KILL after 3 s, like `stop`). Server events gain `Event::Chat(u64, ChatEvent)`.
- Persistence per chat in `paths::state_dir().join("chats").join(id.to_string())`: `chat.json` `{ "agent": "...", "session": "..." }`, `transcript.jsonl`, `agent.log`.
- Lifecycle: a chat starts when its workspace is Ready (at creation for a folder workspace, after setup for an isolated one) and at server start for every Ready workspace (`Start::Load`/`Resume` when `chat.json` has a session, preferring resume when advertised, else `New`). The agent is `Create`'s `agent`, else the first in `agents.toml`; a workspace from before this slice gets the first agent *(ruling: no dialog for old workspaces)*. Env and cwd: the same as a terminal of that workspace gets in `Server::open`. Delete stops the chat before the teardown starts and removes the chat folder after the workspace is forgotten.
- Status: `Starting` until `Ready`; `Working` while a prompt runs; `Waiting` while a permission is pending; `ToRead` after `Ended` until a `ChatSeen` (sent by the app when the chat is on screen); `Failed` after `Exited` with an error (`RetryChat` starts it again with the saved session); else `Quiet`. Prompts sent while `Starting` or `Working` queue on the server, in order, and `queued` counts them. Each `Prompt` appends `Entry::Prompt` at once (so it shows) and builds `ContentBlock`s: text, one image block per image, one `resource_link` per file.
- `Chat { workspace }` replies `Transcript` with the whole file's entries and marks the client as showing it; `ChatEntry` goes to those clients only. `Chats` is broadcast whenever `info()` changes, like `push_terminals`.

- [ ] **Step 1: Write the failing end-to-end tests** in `tests/chat.rs` (real server via `common::serve`, `agents_toml` with the fake agent, a folder workspace on a temp repo):
  - `a_new_workspace_gets_a_chat_that_answers`: `Create { isolated: false, agent: Some("Fake") }` → `Chats` shows it `Quiet` with `session` set and commands `["review"]`; `Chat` → empty `Transcript`; `Prompt "hello"` → `ChatEntry` items fold to `User`, `Agent "echo: hello"`, `Ended`; status goes `Working` then `ToRead`; `ChatSeen` → `Quiet`.
  - `prompts_wait_for_start_and_for_the_turn`: send `Prompt "wait"` and `Prompt "second"` right after `Create`; `queued` reaches 1; `Cancel`; the transcript ends with `User "second"`, `Agent "echo: second"`, `Ended`.
  - `the_transcript_survives_a_restart`: after a prompt, kill the server (`SIGKILL`), start it again → the chat comes back `Quiet` with the same `session`, `Transcript` has the same entries, `$FAKE_AGENT_LOG` shows `session/load`.
  - `a_missing_agent_shows_its_error_and_retries`: agent command `/nonexistent/agent` → `Failed` with an `error`; fix `agents.toml`, `RetryChat` → `Quiet`.
  - `an_agent_dying_mid_turn_ends_the_turn`: `Prompt "crash"` → `Ended { error }`, status `Failed`, error contains "boom".
  - `deleting_a_workspace_stops_its_agent`: note the fake agent pid from `ps` (or `$FAKE_AGENT_LOG` writing its pid), `Prompt "wait"`, `Delete` → within 5 s the pid is gone and the chat folder removed.
  - `a_stale_answer_is_ignored`: `Answer { request: 999 }` → no `Error`, status unchanged.
- [ ] **Step 2:** The tests fail.
- [ ] **Step 3:** Implement `chats.rs`, then the wiring in `server.rs` (keep `server.rs` to dispatch only). Set `PROTOCOL = 3`. Send `Agents` right after `Hello`. Count chats in the idle-exit check (a chat keeps the server alive).
- [ ] **Step 4:** Tests pass, `make test` passes.
- [ ] **Step 5:** Commit "Run a chat per workspace in the server".

### Task 5: The chat in the app

**Files:**
- Create: `crates/pulpo-desktop/src/chat_view.rs`
- Modify: `model.rs`, `shell.rs` (replace "Chat arrives in slice 3"), `sidebar.rs` (status dot), `new_workspace.rs` (agent picker), `main.rs`

**Interfaces:**
- Consumes: protocol (Task 4), `Transcript`/`Item`/`Change` (Task 2).
- Produces: `Model` fields `agents: Vec<String>`, `chats: Vec<ChatInfo>`, `upgrade_waiting: u32`, `transcript: Option<(u64, Transcript)>`, `last_terminal: HashMap<u64, u32>`; `Model::show_chat(&mut self, workspace: Option<u64>)` sends `Chat` when the current workspace changes or the link reconnects; `pub struct ChatView` (an entity holding a `MessageScrollerState` and one `TextView` state per `Agent` item, so a streamed chunk re-renders only its own row).
- Rendering (Claude Desktop is the reference for spacing):
  - `User`: right-aligned rounded bubble on the hover color, text 13px, image thumbnails, file chips.
  - `Agent`: Markdown via `TextView::markdown` with code highlighting and `code_block_actions` (Task 6 fills them).
  - `Thought`: a muted collapsed "Thinking" row, open on click.
  - `Tool`: a compact card: kind icon, title, status (spinner while pending or in progress, check, cross); collapsed by default; open shows each content: diff as old/new lines with the added and removed backgrounds from the theme, text and terminal output in 12px mono, at most 400 px tall with its own scroll.
  - `Plan`: a checklist, one row per entry with its status icon.
  - `Permission`: the tool title and one button per option (allow first, primary), answered buttons replaced by the chosen option's name; clicks send `Answer`.
  - `Ended` with an error: a danger-colored line with the error; plain `Ended` shows nothing.
  - `Session`: a muted divider "New session".
  - Read-only chat: a bar above the composer "This session can't be continued here." with the button "Continue in a new session" (`NewSession`). `Failed`: the error and a "Retry" button (`RetryChat`).
  - Starting: "Starting <agent>..." centered.
- Sidebar dot per spec colors from `ChatStatus` (`Starting` grey, `Failed` danger), placed where the row shows state today; the setup spinner and alert keep priority while the phase isn't Ready.
- Top row: "Update pending: waiting for N agents to finish" in muted text when `upgrade_waiting > 0`.
- New workspace page (it replaced the dialog, crates/pulpo-desktop/src/new_workspace.rs `Form`): an "Agent" select in the card above the footer, listing `agents`, default the first, shown only when there is more than one agent; its value goes in `Create.agent`.
- The app sends `ChatSeen` when the current workspace's chat is `ToRead` and the window is focused.

- [ ] **Step 1: Write the failing tests** (gpui-kit test harness, `client::recorder`, like `shell.rs` tests):
  - `shows_the_current_workspace_chat`: switching current workspace sends `Chat { workspace: Some(2) }`; applying `Transcript` then `ChatEntry` chunks renders one agent row whose text contains "echo: hello".
  - `streams_into_the_last_row_only`: after 50 chunks, the scroller holds 2 items (user, agent).
  - `answers_a_permission`: a `Permission` entry renders buttons `allow` and `reject`; clicking `allow` sends `Answer { request, option: Some("allow") }`.
  - `marks_a_chat_seen`: a `ToRead` current chat in a focused window sends `ChatSeen`.
  - `creates_with_the_chosen_agent`: the dialog with agents `["Claude", "Other"]`, choosing Other, sends `Create { agent: Some("Other"), .. }`; with only `["Claude"]` no select renders and `Create` carries `agent: Some("Claude")`.
  - `continues_a_read_only_chat`: read-only `ChatInfo` shows "Continue in a new session"; clicking sends `NewSession`.
- [ ] **Step 2:** Tests fail.
- [ ] **Step 3:** Implement. Render once offscreen with the existing screenshot approach and compare with Claude Desktop's chat for spacing.
- [ ] **Step 4:** Tests pass, `make test` passes.
- [ ] **Step 5:** Commit "Show the workspace chat".

### Task 6: Command blocks and Run in terminal

**Files:**
- Modify: `crates/pulpo-server/src/server.rs` (`Run`), `crates/pulpo-desktop/src/chat_view.rs`, `model.rs`, `shell.rs`, `term_view.rs` (record `last_terminal` on focus), `tests/chat.rs` or `tests/server.rs`

**Interfaces:**
- Consumes: `pty::Pty::foreground()`, `Server::open`, `Spawned`.
- Produces: server handling of `Run`: when `terminal` names a live terminal of that same workspace whose PTY foreground group is its shell's pid, write `command` then `\r` to it and reply `Spawned { workspace, id }` with that id; otherwise open a new terminal in the workspace (as `Spawn` does), write the same, and reply `Spawned` with the new id. Multi-line commands are written with bracketed paste markers when the terminal has bracketed paste on, so the shell gets them as one edit. `pub fn is_shell(lang: &str) -> bool` in `chat_view.rs`: `bash`, `sh`, `shell`, `zsh`, `console` (case-insensitive).
- App: for shell blocks, `code_block_actions` renders two 16px ghost icon buttons, Run (`IconName::Play`, tooltip "Run in terminal") and Copy (`IconName::Copy`, tooltip "Copy"); Copy writes the code to the clipboard; Run sends `Run { workspace, terminal: last_terminal[workspace], command, rows, cols }` with the size of the terminal area, and on the `Spawned` reply the shell shows the Terminal tab and focuses that terminal. Other languages get only Copy.
- "Open in terminal": when `ChatInfo.resume` is set, an icon button (`IconName::SquareTerminal`, tooltip "Open in terminal") at the right of the main column's top row sends `Run` with that command and no terminal.

- [ ] **Step 1: Write the failing tests:**
  - Server, `run_types_into_an_idle_terminal`: spawn a terminal with `SHELL=/bin/sh`, `Run { terminal: Some(id), command: "echo ran-here" }` → `Spawned` with the same id and the screen shows `ran-here`.
  - Server, `run_opens_a_terminal_when_busy`: in that terminal type `sleep 30\r`, wait for the foreground to change, `Run` → `Spawned` with a new id whose screen shows the output.
  - Server, `run_never_types_into_another_workspace`: `Run` on workspace A with a terminal id of workspace B opens a new terminal in A.
  - App, `shell_blocks_get_run_and_copy`: an agent item with a fenced `bash` block renders buttons with tooltips "Run in terminal" and "Copy"; a `rust` block renders only "Copy"; clicking Run sends `Run` with `terminal: Some(<last focused>)` and the block's text.
  - App, `is_shell_matches_the_spec_languages`: true for the five, false for `rust`, `""`, `python`.
- [ ] **Step 2:** Tests fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Tests pass, `make test` passes.
- [ ] **Step 5:** Commit "Run command blocks in a terminal".

### Task 7: Upgrades wait for idle chats and keep them

**Files:**
- Modify: `crates/pulpo-server/src/server.rs` (upgrade condition, `Resume`, `hand_over`, `resume`), `chats.rs`, `chat.rs` (`Start::Adopt`), `crates/pulpo-desktop/tests/chat.rs`

**Interfaces:**
- Consumes: `Chats::idle`, `Chat { pid, stdin, stdout }`.
- Produces: `SavedChat { workspace: u64, agent: String, session: String, pid: i32, stdin: RawFd, stdout: RawFd, modes, options, commands }` in `Resume` (`#[serde(default)] chats: Vec<SavedChat>`). The upgrade runs only when `chats.idle()`; until then `Chats.upgrade_waiting` counts the chats that aren't idle. At handover each chat thread is stopped without closing the pipes (the server keeps the fds; CLOEXEC cleared like terminal masters) and the agent is never signalled. The new server rebuilds each chat with `Chat::adopt(saved, events)` (`Start::Adopt`): a fresh connection over the same fds with no `initialize` and no session request, straight to `Ready`. If the raw v1 builder refuses session requests before `initialize`, use `Builder::new` (the crate's version-neutral builder) for adopted connections and record the ruling.
- `shortcut:` an agent notification arriving in the instant between the old reader stopping and the new one starting can be lost; the window is milliseconds and only idle chats are handed over.

- [ ] **Step 1: Write the failing tests:**
  - `an_upgrade_keeps_the_agent_and_its_session`: prompt "hello", then `upgrade(conn, &state)` (the existing helper in `tests/server.rs`, moved to `common`) → the fake agent's pid is unchanged, `Chats` shows the same session, `Prompt "again"` answers "echo: again", and the transcript has both turns.
  - `an_upgrade_waits_for_a_running_turn`: `Prompt "wait"`, request the upgrade → `Chats.upgrade_waiting == 1` and the server pid's exe is unchanged after 1 s; `Cancel` → the upgrade happens (Hello from the new build).
- [ ] **Step 2:** Tests fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Tests pass, `make test` passes.
- [ ] **Step 5:** Commit "Hand idle chats over on upgrade".

### Task 8: The composer

**Files:**
- Create: `crates/pulpo-desktop/src/composer.rs`
- Modify: `chat_view.rs`, `keys.rs` (⌘L `FocusComposer`), `crates/pulpo-desktop/Cargo.toml` (`ignore.workspace = true`)

**Interfaces:**
- Consumes: `ChatInfo` (commands, modes, options, status, queued), protocol.
- Produces: `pub struct Composer` entity with a multi-line gpui-kit input that grows to 8 lines then scrolls; placeholder "Message <agent>"; Enter sends `Prompt`, Shift-Enter inserts a newline; empty text with no attachments sends nothing.
  - `/` at the start opens a completion list of `commands` (name and description); choosing inserts `/<name> `.
  - `@` opens a file list of the workspace (walked once per open with `ignore::WalkBuilder` on a background task, gitignore respected, capped at 20,000 files) filtered by the typed text; choosing adds a file chip and removes the `@query`; chips go in `Prompt.files`.
  - Pasting an image adds an image chip (`Attachment`) with its mime and base64 data (`pulpo_server::transcript::base64`); chips have ×.
  - Under the input: a mode select (from `modes`) and one select per config option of category model (`SetMode`, `SetOption`), each hidden when the agent offers none; on the right, Send, replaced by Stop (`Cancel`, `IconName::Square`) while `Working` or `Waiting`; "N queued" in muted text when `queued > 0`.
  - ⌘L focuses the composer of the current workspace.

- [ ] **Step 1: Write the failing tests:**
  - `enter_sends_and_shift_enter_breaks`: typing "hi", Shift-Enter, "there", Enter sends `Prompt { text: "hi\nthere", .. }` and clears the input.
  - `slash_completes_commands`: with commands `review`, typing `/re` lists `review`; confirming leaves `/review ` in the input.
  - `at_attaches_a_file`: in a temp workspace with `src/main.rs` and an ignored `target/x`, typing `@main` lists only `src/main.rs`; confirming then Enter sends `files: ["src/main.rs"]` (relative to the workspace).
  - `stop_cancels_a_running_turn`: with status `Working` the Stop button shows; clicking sends `Cancel`.
  - `pickers_follow_the_agent`: with modes `default`/`plan` the mode select shows and choosing `plan` sends `SetMode`; with no modes and no options neither select renders.
  - `cmd_l_focuses_the_composer`.
- [ ] **Step 2:** Tests fail.
- [ ] **Step 3:** Implement. Use gpui-kit's input completion support if it fits the `/` and `@` lists; otherwise a popover list under the input.
- [ ] **Step 4:** Tests pass, `make test` passes.
- [ ] **Step 5:** Commit "Add the chat composer".

### Task 9: Real agents, look and spec

**Files:**
- Modify: spec (only what the build changed), `docs/superpowers/plans/2026-11-25-slice-1-followups.md` (deferred items)

- [ ] **Step 1:** Run the app against the real Claude adapter in a scratch folder workspace (never in the owner's repositories): send a prompt, open a tool card, answer a permission, run a command block, restart the server and check the chat resumes. Note any adapter behavior the fake agent doesn't cover and add it to the fake agent and a test.
- [ ] **Step 2:** Render the chat offscreen with a long transcript and compare with Claude Desktop's chat: spacing, bubble, card density. Fix what differs.
- [ ] **Step 3:** Update the spec where the build decided something (the `agents.toml` defaults, any ruling). Add deferred items to the follow-ups doc.
- [ ] **Step 4:** `make test` passes. Commit "Check chats against real agents".
