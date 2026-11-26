# Slice 2: Terminals. Implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for
> tracking.

**Goal:** Real terminals in the Terminal tab. Each workspace has its shells, split Pulpo-style, owned by the
background server, so they keep running when the app quits and survive a server upgrade.

**Architecture:**

- **The server owns each terminal:** a PTY (ported from Pulpo's `pty.rs`) and the only `alacritty_terminal`
  emulator, fed by a reader thread.
- **The app is a viewer.** It sends the bytes it encodes from keys, mouse and paste, plus resize, scroll and
  selection requests. The server streams back screen frames: only the lines that changed, throttled, for the
  terminals the app watches. The app draws those frames with its own GPUI element.
- **The emulator runs once, in the server.** The spec said "runs twice, server and app mirror, as in Pulpo". That
  is changed by ruling S2-1 below: with `alacritty_terminal`, a mirror needs a snapshot format the crate doesn't
  have (the primary screen can't even be read while the alternate screen is active). A single emulator removes
  that whole layer.
- **Upgrade:** the server hands over the PTY fds plus a ring buffer of each terminal's raw output, and the new
  server replays it into a fresh emulator.

**Tech stack:**

- `alacritty_terminal = "0.26"` (Apache-2.0, MSRV 1.85; we use its `Term`, `vte::ansi::Processor`, selection and
  scroll, never its own `tty`/`EventLoop`).
- Everything from slice 1: GPUI via `gpui-kit 0.11`, `libc`, `serde`, `serde_json`.

**Spec:** `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`. Read "Architecture", "Terminal tab",
"Keys", "Look" and "Persistence".

**Source being ported (read-only):** `/Users/valentin.karkouz/Documents/code/pulpo`:
- `src/pty.rs` (PTY spawn);
- `src/server.rs` (terminal reader threads with `select` + wake pipe, the stop sequence `Stopping`, the
  working/unread heuristics `BUSY_FOR`/`ECHO`/`BLIP`/`TASK`, the upgrade handover of terminals);
- `src/term.rs` (`encode_key`, `encode_mouse`, bracketed paste: logic to port onto GPUI's `Keystroke`);
- `tests/server.rs` (`keeps_terminals_across_an_upgrade_and_stops_them_on_close`, a model for the end-to-end
  tests).

Never copy Zed's terminal code (GPL-3).

**Research notes:**
`/private/tmp/claude-502/-Users-valentin-karkouz-Documents-code-pulpo-app/1c90a67e-0a96-400f-b85d-1c589cf735a0/scratchpad/research/alacritty-report.md`
(exact `alacritty_terminal` 0.26 and gpui-pre 0.3.14 text APIs) and a probe crate next to it.

## Rulings carried into this plan

- **S2-1:** one emulator, in the server; the app draws frames. It supersedes the spec's mirror design. If wrong, a
  mirror can be added later behind the same protocol.
- **S2-2: upgrade by replaying a raw output ring buffer.**
  - 4 MB per terminal, then a resize nudge (rows-1, then rows) so full-screen programs redraw.
  - Limit: scrollback older than the buffer is lost across an upgrade. Note it with a `shortcut:` comment.
- **S2-3: frames are JSON inside the existing binary OUTPUT frame kind.** This avoids a new serializer. Limit: size
  under heavy output, mitigated by sending only damaged lines and throttling to one frame per terminal every 16 ms.
  Note it with a `shortcut:` comment, to move to a compact binary encoding if profiling shows the need.
- **S2-4: the server resolves colors to RGB with Pulpo's ANSI palette** (the 16 colors from `pulpo:src/theme.rs`
  `PULPO_ANSI`, the standard xterm 256-color cube for 16-255). The terminal's default foreground and background are
  sent as "default", so the app uses its theme colors.
- **S2-5: a workspace gets its first shell lazily.** When a workspace that's ready (or a folder workspace) becomes
  current and has no terminal, the app asks for one. This is the spec's "a workspace starts with one shell", done
  without the server guessing.

## Global Constraints

Slice 1's constraints all still hold. These ones bind this slice:

- Rust 1.92+, edition 2024, macOS 15+.
- `gpui-kit = "0.11.0"` only, no direct gpui dependency.
- MIT license. No Zed code.
- Folders: state `~/.local/state/pulpo-desktop/`, config `~/.config/pulpo-desktop/`.
- The server folder is `state/server`, or `state/server-nested` when the server is started from inside one of our
  own terminals (env `PULPO_DESKTOP_TAB` set).
- UI: one text size (`theme::text()`, 13px system font), one icon size (`theme::icon_size()`, 16px). Colors from
  `theme.rs`. No animations except our own spinner. No dimming behind dialogs.
- Terminal text uses the theme's mono font. Pick one terminal font size and define it once in `theme.rs` (e.g.
  `theme::terminal_text()`, 13px).
- Terminal environment: `TERM=xterm-256color`, `COLORTERM=truecolor`, `PULPO_DESKTOP_TAB=<server pid>-<terminal id>`,
  `TERM_PROGRAM` and `TERM_PROGRAM_VERSION` removed. Plus:
  - for an isolated workspace, the login-shell environment and `worktree::env`, built the same way setup scripts
    get theirs in `scripts.rs`;
  - for a folder workspace, the login-shell environment only.
- Stop sequence, as in Pulpo:
  1. SIGINT to the foreground group, waiting up to 10 s, with a second SIGINT after 500 ms when the foreground
     program is `claude` or `codex`;
  2. SIGHUP to every process group of the terminal, waiting 3 s;
  3. SIGTERM, waiting 3 s;
  4. SIGKILL.
- Coding rules: `AGENTS.md`. Never the em dash, almost no comments, `shortcut:` comments for known limits.
- `make test` passes with pristine output at the end of every task. Never `make install` from an agent, never
  create workspaces in the owner's real repositories.

## Review Focus

1. **A flood of output** (`yes`, `cat` of a huge file). The app stays responsive, the server's memory stays bounded
   (RSS under 200 MB), frames are throttled, and Ctrl-C stops it promptly. *(Test in Task 3.)*
2. **Closing a terminal whose program ignores SIGINT** (`trap '' INT; sleep 1000`). The close escalates and the
   terminal is gone within about 20 s; no orphan processes remain. *(Test in Task 3.)*
3. **Wide characters, emoji and combining marks.** They occupy the right columns (2 for wide), and the cursor and
   selection line up after them. *(Tests in Tasks 2 and 9.)*
4. **The app quits and is relaunched while a long command runs.** The output kept flowing in the server, and the
   reconnected app shows the current screen and the scrollback. *(Test in Task 3.)*
5. **A server upgrade while a full-screen program runs** (`less`, `top`). Afterwards the screen is redrawn
   correctly and the program still has its terminal. *(Test in Task 7.)*

---

## File structure

```
crates/pulpo-server/src/
├── pty.rs          ported from pulpo:src/pty.rs (spawn on a PTY, resize, foreground, hang up, reap)
├── terminal.rs     Terminal: Pty + Term + Processor + ring buffer + title + activity; Listener replies
├── screen.rs       Screen, Line, Run, Cursor, Modes: built from a Term (damage aware), palette resolution
├── stopping.rs     the stop sequence, ported from pulpo:src/server.rs Stopping
├── proto.rs        + terminal messages (PROTOCOL 2)
└── server.rs       + terminals: spawn, reader threads, input writer, frames, close, reap, persistence, upgrade
crates/pulpo-desktop/src/
├── term_input.rs   encode keys, mouse and paste for a terminal (pure functions + tests)
├── term_view.rs    TermView entity + the GPUI element that paints a Screen; mouse, keys, scroll, selection, links
├── terminals.rs    per-workspace terminals: split tree, layout rule, persistence; the Terminal tab body
└── (shell.rs, model.rs, layout.rs, keys.rs, theme.rs updated)
```

---

### Task 1: PTY and the terminal core in the server

**Files:**
- Create: `crates/pulpo-server/src/pty.rs` (port of `pulpo:src/pty.rs`), `crates/pulpo-server/src/terminal.rs`
- Modify: `Cargo.toml` (workspace dependency `alacritty_terminal = "0.26"`), `crates/pulpo-server/Cargo.toml`,
  `lib.rs`

**Interfaces:**
- Produces, in `pty`: `Pty`, `spawn(program, args, cwd, env, unset, (rows, cols)) -> io::Result<Pty>`,
  `Pty::{resize, foreground, exited, hang_up}`, `set_cloexec`. Pulpo's exact behavior: CLOEXEC master, `setsid` +
  `TIOCSCTTY` in pre_exec, signal handlers reset.
- Produces, in `terminal`:
  - `pub struct Terminal { pub id: u32, pub tag: String, pub workspace: u64, pub cwd: PathBuf, pub title: String, .. }`
  - `Terminal::new(id, tag, workspace, cwd, pty: Pty, rows, cols) -> Terminal`: builds `Term::new(Config { scrolling_history: 10_000, .. }, &TermSize, Listener)`.
  - `fn feed(&mut self, bytes: &[u8]) -> Vec<u8>`: advances the processor, appends to the 4 MB ring buffer
    (keeping the newest bytes), updates the activity timestamps, and returns the reply bytes the emulator asked to
    write back to the PTY (`Event::PtyWrite`, plus color, clipboard-load and text-area-size requests answered
    from our palette and size). Captures `Event::Title`/`ResetTitle` and `Event::Bell` (bell marks unread).
  - `fn resize(&mut self, rows: u16, cols: u16)`: `term.resize` + `pty.resize`.
  - `fn buffer(&self) -> &[u8]`.

  `Listener` is an `EventListener` collecting events into a `RefCell<Vec<Event>>` drained after each `advance`.

- [ ] **Step 1: Port Pulpo's PTY test** `runs_a_program_on_a_terminal` (`stty size; tty` reports the size and a
  `/dev/tty`).
- [ ] **Step 2: Write the failing tests in `terminal.rs`:**

```rust
#[test]
fn shows_what_a_program_prints() {
    let mut t = terminal_running("printf 'hello\\r\\nworld'", 5, 20);
    t.feed(b"hello\r\nworld");
    assert_eq!(t.line_text(0), "hello");
    assert_eq!(t.line_text(1), "world");
}

#[test]
fn answers_a_cursor_position_query() {
    let mut t = idle_terminal(5, 20);
    assert_eq!(t.feed(b"ab\x1b[6n"), b"\x1b[1;3R");
}

#[test]
fn keeps_the_title_and_marks_a_bell_unread() {
    let mut t = idle_terminal(5, 20);
    t.feed(b"\x1b]0;build\x07\x07");
    assert_eq!(t.title, "build");
    assert!(t.unread);
}

#[test]
fn keeps_only_the_newest_four_megabytes_of_output() {
    let mut t = idle_terminal(5, 20);
    for _ in 0..5 { t.feed(&vec![b'x'; 1 << 20]); }
    assert_eq!(t.buffer().len(), 4 << 20);
}
```

  `line_text(row)` is a small `#[cfg(test)]` helper reading the grid. `idle_terminal` spawns `cat` on a PTY.
- [ ] **Step 3: Run them.** `cargo test -p pulpo-server terminal`. Expected: FAIL to compile.
- [ ] **Step 4: Implement** `pty.rs` and `terminal.rs`.
- [ ] **Step 5: Run them.** `make test`. Expected: PASS.
- [ ] **Step 6: Commit.** "Run a terminal emulator on a pseudo-terminal in the server"

---

### Task 2: Screen frames built from the emulator

**Files:**
- Create: `crates/pulpo-server/src/screen.rs`

**Interfaces:**
- Produces:

```rust
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Screen {
    pub rows: u16, pub cols: u16,
    pub full: bool,                 // true: `lines` holds every row; false: only the changed ones
    pub lines: Vec<Line>,
    pub cursor: Option<Cursor>,     // None when hidden or scrolled into history
    pub modes: Modes,
    pub display_offset: u32, pub history: u32,
    pub selection: Vec<(u16, u16, u16)>, // per visible row: (row, first col, last col)
}
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Line { pub row: u16, pub runs: Vec<Run> }
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Run { pub text: String, pub cols: u16, pub fg: Paint, pub bg: Paint, pub flags: u16 }
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub enum Paint { Default, Rgb(u32) }
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Cursor { pub row: u16, pub col: u16, pub shape: CursorShape }   // Block | Beam | Underline | HollowBlock
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
pub struct Modes { pub app_cursor: bool, pub bracketed_paste: bool, pub alt_screen: bool, pub focus_events: bool,
                   pub alternate_scroll: bool, pub mouse: MouseMode, pub sgr_mouse: bool, pub utf8_mouse: bool }
```

  `MouseMode` is `None | Click | Drag | Motion`. Flag bits are fixed constants in `screen.rs`: `BOLD`, `ITALIC`,
  `UNDERLINE`, `DOUBLE_UNDERLINE`, `UNDERCURL`, `STRIKEOUT`, `DIM`, `INVERSE`, `HIDDEN`, `WIDE`.

- `pub fn screen(term: &Term<impl EventListener>, full: bool) -> Screen`:
  - When `full` is false, emits only the lines in `term.damage()`, then calls `reset_damage()`.
  - Consecutive cells with the same style merge into one run.
  - A wide character counts 2 columns, and its spacer cell is skipped.
  - Zero-width characters are appended to their cell's text.
  - INVERSE is applied by swapping fg and bg on the server.
  - Colors are resolved per ruling S2-4.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn merges_cells_of_one_style_into_runs() {
    let s = screen_of(b"ab\x1b[31mcd\x1b[0me", 2, 10, true);
    let runs = &s.lines[0].runs;
    assert_eq!(runs.iter().map(|r| r.text.as_str()).collect::<Vec<_>>()[..3], ["ab", "cd", "e"]);
    assert_eq!(runs[1].fg, Paint::Rgb(0xEB5757));
}

#[test]
fn wide_and_combining_characters_take_their_columns() {   // Review Focus 3
    let s = screen_of("a界e\u{301}x".as_bytes(), 1, 10, true);
    let cols: u16 = s.lines[0].runs.iter().map(|r| r.cols).sum();
    assert_eq!(cols, 10);
    assert!(s.lines[0].runs.iter().any(|r| r.text.contains("e\u{301}")));
    assert_eq!(s.cursor.unwrap().col, 5); // a(1) 界(2) é(1) x(1)
}

#[test]
fn sends_only_the_lines_that_changed() {
    let mut t = term(3, 10); feed(&mut t, b"one\r\ntwo\r\nthree"); screen(&t, true);
    feed(&mut t, b"\x1b[2;1Hxx");
    let s = screen(&t, false);
    assert!(!s.full);
    assert_eq!(s.lines.iter().map(|l| l.row).collect::<Vec<_>>(), [1]);
}

#[test]
fn reports_the_modes_the_app_needs_to_encode_input() {
    let s = screen_of(b"\x1b[?1h\x1b[?2004h\x1b[?1000h\x1b[?1006h\x1b[?1049h", 3, 10, true);
    assert!(s.modes.app_cursor && s.modes.bracketed_paste && s.modes.sgr_mouse && s.modes.alt_screen);
    assert_eq!(s.modes.mouse, MouseMode::Click);
}
```

- [ ] **Step 2: Run them, implement `screen.rs`, run them again.** `make test`. Expected: FAIL first, then PASS.
- [ ] **Step 3: Commit.** "Turn the emulator's screen into frames the app can draw"

---

### Task 3: Terminals over the protocol: spawn, input, frames, close

**Files:**
- Create: `crates/pulpo-server/src/stopping.rs` (port of Pulpo's `Stopping`, `Stage`, `advance`, `signal`)
- Modify: `proto.rs`, `server.rs`, `client.rs`, `crates/pulpo-desktop/tests/{common/mod.rs, server.rs}`

**Interfaces:**
- `PROTOCOL` becomes 2.
- `ToServer` adds:
  - `Spawn { workspace: u64, rows: u16, cols: u16 }`
  - `Resize { id: u32, rows: u16, cols: u16 }`
  - `Close { id: u32 }`
  - `Watch { ids: Vec<u32> }`
  - `Seen { id: u32 }`

  Input bytes travel in binary `INPUT` frames (`proto::input(id, bytes)`, as in Pulpo).
- `ToClient` adds:
  - `Terminals { list: Vec<TermInfo> }`, with
    `TermInfo { id: u32, tag: String, workspace: u64, title: String, cwd: PathBuf, working: bool, unread: bool }`;
  - `Spawned { workspace: u64, id: u32 }`, sent to the requester only.

  Screens travel in binary `OUTPUT` frames: `proto::output(id, &serde_json::to_vec(&Screen))` (ruling S2-3).
- Server behavior:
  - **Spawn:** runs the login shell (`$SHELL -l`, from the captured login environment) in the workspace's root
    with the terminal environment from the Global Constraints. Ids count up from 1. Tags are
    `<server pid>-<id>`.
  - **Threads:** one reader thread per terminal (Pulpo's `select` on the master plus a wake pipe) sends output
    events to the loop, and one writer thread takes input.
  - **Frames:** the loop feeds output, writes the replies back to the PTY, and marks the terminal dirty. On each
    tick (at most every 16 ms per terminal), each client watching a dirty terminal gets a damage frame.
    `Watch` and `Resize` send a full frame.
  - **Close:** runs the stop sequence (`stopping.rs`). Once the processes are gone and the PTY is reaped, the
    terminal leaves the list. A terminal whose shell exits on its own also leaves.
  - **Broadcast:** `Terminals` goes to every client on changes, and on `Hello` after `Workspaces`.
  - **Idle exit:** terminals keep the server alive.
  - **Deleting a workspace** closes its terminals first.

- [ ] **Step 1: Write the failing end-to-end tests** (spawn the real binary as in slice 1):

```rust
#[test]
fn runs_a_shell_in_the_workspace_and_streams_its_screen() {
    // folder workspace on a temp repo; Spawn{workspace, rows: 10, cols: 40}; Watch{[id]}
    // send input "echo pulpo-$((40+2))\r"; until a Screen frame whose text contains "pulpo-42"
}

#[test]
fn a_flood_of_output_stays_bounded_and_stops_on_ctrl_c() {          // Review Focus 1
    // input "yes\r"; for 3 s count frames: at most ~70 per second for that terminal; server RSS (ps -o rss) < 200 MB;
    // input "\x03"; until a frame shows the prompt again within 5 s
}

#[test]
fn closing_escalates_until_the_program_is_gone() {                    // Review Focus 2
    // input "trap '' INT; sleep 1000\r"; Close{id}; until Terminals no longer lists it within 25 s;
    // pgrep -f "sleep 1000" finds nothing
}

#[test]
fn a_reconnected_app_gets_the_current_screen() {                      // Review Focus 4
    // input "for i in $(seq 1 50); do echo line$i; sleep 0.05; done\r"; drop the connection after 0.5 s;
    // reconnect, Watch: the first frame is full and, within 5 s, shows line50
}
```

- [ ] **Step 2: Run them, implement, run them again.** `make test`, plus the end-to-end tests five times for
  flakiness. Expected: FAIL first, then PASS.
- [ ] **Step 3: Commit.** "Run workspace shells in the server and stream their screens"

---

### Task 4: Scrollback, selection and copy

**Files:**
- Modify: `proto.rs`, `server.rs`, `terminal.rs`, tests.

**Interfaces:**
- `ToServer` adds:
  - `Scroll { id: u32, delta: i32 }`: positive scrolls up into history. Input bytes reset the scroll to the
    bottom.
  - `Select { id: u32, kind: SelectKind, start: (i32, u16), end: (i32, u16) }`, where `SelectKind` is
    `Simple | Word | Line` and points are (viewport row, col), the row negative into history.
  - `ClearSelection { id: u32 }`
  - `Copy { id: u32 }`
- `ToClient` adds `Copied { id: u32, text: String }`, sent to the requester only.
- Scrolling and selection changes send a full frame. Selection uses `alacritty_terminal`'s `Selection` and
  `selection_to_string`.

- [ ] **Step 1: Write the failing end-to-end tests:**
  - `scrolls_into_history_and_back_on_input`: print 100 lines, then `Scroll{delta: 30}`. The next full frame has
    `display_offset == 30` and shows older lines. After input, `display_offset == 0`.
  - `copies_the_selected_text`: print `alpha beta`, `Select{kind: Word}` on `beta`, `Copy`. Expect
    `Copied{text: "beta"}`.
- [ ] **Step 2: Implement until they pass.** `make test`.
- [ ] **Step 3: Commit.** "Scroll terminals into their history and copy a selection"

---

### Task 5: Working and unread

**Files:**
- Modify: `terminal.rs`, `server.rs`, tests.

**Interfaces:**
- Port Pulpo's heuristics as they are:
  - constants `BUSY_FOR` 1500 ms, `ECHO` 400 ms, `BLIP` 300 ms, `TASK` 1 s;
  - output within `ECHO` of input counts as an answer, not work;
  - a run of output shorter than `BLIP` is a redraw;
  - a run of at least `TASK` that ends marks the terminal unread;
  - a bell marks it unread;
  - a new prompt (OSC 133 A) ends runs, if the emulator surfaces it (otherwise a `shortcut:` comment).
- `TermInfo.working` and `.unread` come from them. `Seen { id }` clears unread.
- Changes are broadcast at most once per tick.

- [ ] **Step 1: Write the failing tests**, unit tests with a fake clock where possible:
  - `a_long_run_of_output_marks_unread_and_seen_clears_it`
  - `echo_of_typing_is_not_work`
  - `a_bell_marks_unread`
- [ ] **Step 2: Implement until they pass.** `make test`.
- [ ] **Step 3: Commit.** "Tell when a terminal is working and when it has something to read"

---

### Task 6: The terminal environment and nested servers

**Files:**
- Modify: `server.rs`, `scripts.rs` (share the environment builder), `paths.rs` or `server::dir`, tests.

**Interfaces:**
- `server::dir()` = `state_dir()/server-nested` when `PULPO_DESKTOP_TAB` is set, else `state_dir()/server`.
- Terminal environment as in Global Constraints.

- [ ] **Step 1: Write the failing end-to-end tests:**
  - `an_isolated_workspace_shell_has_its_ports_and_compose_project`: `echo $PULPO_PORT $COMPOSE_PROJECT_NAME $TERM`
    shows the workspace's values and `xterm-256color`.
  - `a_folder_workspace_shell_has_no_workspace_variables`.
  - `a_server_started_inside_a_terminal_uses_the_nested_folder`: `serve` with `PULPO_DESKTOP_TAB=1-1` creates its
    socket under `server-nested`.
- [ ] **Step 2: Implement until they pass.** `make test`.
- [ ] **Step 3: Commit.** "Give workspace shells their environment and keep nested servers apart"

---

### Task 7: Keep terminals across a server upgrade

**Files:**
- Modify: `server.rs` (Resume carries terminals), `terminal.rs`, tests.

**Interfaces:**
- `Resume` gains `terminals: Vec<SavedTerminal { id, tag, workspace, cwd, title, unread, master: RawFd, pid: i32, rows, cols, buffer_file: PathBuf }>`.
  Each buffer is written to its own file next to `upgrade.json` (0600) and removed after resume.
- Upgrade sequence additions:
  1. Wake and join the reader threads without losing bytes (Pulpo's wake pipe): drain, then feed.
  2. Clear CLOEXEC on the masters.
  3. Hand over as in slice 1.
- On resume:
  1. Rebuild each `Term` by replaying its buffer (ruling S2-2).
  2. Resize-nudge every terminal (rows-1, then rows) so full-screen programs redraw.
  3. Restart the threads.
- The upgrade still waits for in-flight creations and stops. Terminals don't block it.

- [ ] **Step 1: Write the failing end-to-end tests:**
  - `keeps_terminals_and_their_screen_across_an_upgrade`: `echo before-upgrade`, then upgrade. The same server
    pid. A full frame after reconnecting shows `before-upgrade`. `echo after` works.
  - `a_full_screen_program_redraws_after_an_upgrade` (Review Focus 5): run
    `printf '\e[?1049h\e[2J\e[5;5Hfull-screen'; trap 'printf "\e[2J\e[5;5Hredrawn"' WINCH; sleep 1000`, upgrade.
    The frame after reconnecting shows `redrawn` (the nudge sent SIGWINCH) and `alt_screen` is still true.
- [ ] **Step 2: Implement until they pass.** `make test`, plus the upgrade tests five times.
- [ ] **Step 3: Commit.** "Keep terminals and their screens across a server upgrade"

---

### Task 8: Reopen shells after the server restarts

**Files:**
- Modify: `server.rs`, tests.

**Interfaces:**
- The server writes `state_dir()/terminals.json` (tag, workspace, cwd) whenever the list changes, via `.tmp` and
  rename.
- On a fresh start (not `--resume`), for each saved entry whose workspace still exists, it spawns a fresh login
  shell in that cwd with the same tag, so the app's layout still finds it. Nothing is re-run.
- A terminal closed on purpose is removed from the file. Quitting the app doesn't touch it.

- [ ] **Step 1: Write the failing end-to-end test** `reopens_shells_after_the_server_restarts`: spawn two terminals,
  SIGKILL the server, start it again. `Terminals` lists two terminals with the same tags and cwds.
- [ ] **Step 2: Implement until it passes.** `make test`.
- [ ] **Step 3: Commit.** "Reopen a workspace's shells when the server starts again"

---

### Task 9: The terminal element in the app

**Files:**
- Create: `crates/pulpo-desktop/src/term_view.rs`
- Modify: `model.rs` (apply `Terminals`, `Spawned`, output frames, `Copied`), `client.rs` event types if needed,
  `theme.rs` (`terminal_text()`, cursor and selection colors)

**Interfaces:**
- `pub struct TermView { pub id: u32, screen: Screen (full state, damage frames applied), focus: FocusHandle, .. }`
  as an entity, with `fn apply(&mut self, frame: Screen)`: a full frame replaces the screen, a damage frame
  replaces its lines.
- The element:
  - Measures the cell size from the mono font (`text_system().advance(font_id, size, 'm')`, line height = size ×
    1.3, rounded to whole pixels).
  - On layout, sends `Resize` when rows or cols change, debounced 50 ms.
  - Paints each line:
    1. merged background quads for non-default backgrounds;
    2. each run through `shape_line` + `ShapedLine::paint` with `force_width` = `cols × cell width`, so wide and
       odd glyphs stay on the grid;
    3. underline and strikethrough via `TextRun`;
    4. the selection as translucent accent quads;
    5. the cursor: a block (filled, with its glyph redrawn inverted), a beam (2px), an underline (2px), or a
       hollow block when unfocused.
  - Default fg and bg come from the theme.

- [ ] **Step 1: Write the failing tests:**
  - `applies_damage_frames_over_a_full_frame` (pure: a full frame, then a damage frame for row 1; the screen holds
    the merged lines);
  - `measures_rows_and_cols_from_its_bounds` (headless window: an 800×400 element → rows and cols from the cell
    size);
  - `paints_wide_characters_on_two_cells` (headless render: element bounds per run, or a cell-position helper
    returning x for col 3 after `a界`, equal to 3 × cell width).
- [ ] **Step 2: Implement until they pass.** Render a frame with colors, a wide char, an emoji, a selection and the
  cursor to `/private/tmp/claude-502/-Users-valentin-karkouz-Documents-code-pulpo-app/1c90a67e-0a96-400f-b85d-1c589cf735a0/scratchpad/term-view.png`
  offscreen, the way earlier slices did, and check it.
- [ ] **Step 3: Commit.** "Draw terminal screens in the app"

---

### Task 10: Keys, mouse and paste encoding

**Files:**
- Create: `crates/pulpo-desktop/src/term_input.rs`

**Interfaces:** pure functions, the logic ported from `pulpo:src/term.rs` `encode_key`/`encode_mouse`/paste onto
GPUI types.

- `pub fn key(keystroke: &Keystroke, modes: &Modes) -> Option<Vec<u8>>`:
  - printable `key_char`;
  - Ctrl+letter becomes its control byte;
  - Option is Meta (an ESC prefix);
  - Enter `\r`, Shift-Enter `\x1b\r`, Tab, Shift-Tab `\x1b[Z`, Backspace `\x7f`, Esc;
  - arrows and Home/End as `CSI A..D/H/F`, or `SS3` with `app_cursor`, with modifiers as `CSI 1;<mod>X`;
  - PageUp/PageDown/Insert/Delete `CSI n~`;
  - F1-F12.

  ⌘-combinations return `None` (they're app shortcuts).
- `pub fn paste(text: &str, modes: &Modes) -> Vec<u8>`: bracketed when the mode is on; newlines become `\r`; any
  ESC inside a bracketed paste is stripped.
- `pub fn mouse(kind: MouseKind, button: Button, col: u16, row: u16, mods: Modifiers, modes: &Modes) -> Option<Vec<u8>>`:
  SGR (`CSI < b;x;y M/m`) when `sgr_mouse`; UTF-8 and legacy X10 otherwise; `None` when `modes.mouse` doesn't ask
  for this kind.
- `pub fn wheel(lines: i32, col: u16, row: u16, modes: &Modes) -> Wheel`, where `Wheel` is `Bytes(Vec<u8>)` (mouse
  reporting, or arrows when `alt_screen && alternate_scroll`) or `Scroll(i32)` (ask the server).

- [ ] **Step 1: Write the failing table tests**, one per row of the lists above, with exact bytes. Examples:

```rust
assert_eq!(key(&ks("up"), &Modes::default()), Some(b"\x1b[A".to_vec()));
assert_eq!(key(&ks("up"), &Modes { app_cursor: true, ..Default::default() }), Some(b"\x1bOA".to_vec()));
assert_eq!(key(&ks("shift-up"), &Modes::default()), Some(b"\x1b[1;2A".to_vec()));
assert_eq!(key(&ks("ctrl-c"), &Modes::default()), Some(vec![3]));
assert_eq!(key(&ks("alt-b"), &Modes::default()), Some(b"\x1bb".to_vec()));
assert_eq!(key(&ks("cmd-c"), &Modes::default()), None);
assert_eq!(paste("a\nb", &Modes { bracketed_paste: true, ..Default::default() }), b"\x1b[200~a\rb\x1b[201~".to_vec());
assert_eq!(mouse(MouseKind::Down, Button::Left, 4, 2, Modifiers::default(), &sgr_click()), Some(b"\x1b[<0;5;3M".to_vec()));
```

- [ ] **Step 2: Implement until they pass.** `make test`.
- [ ] **Step 3: Commit.** "Encode keys, mouse and paste for terminals"

---

### Task 11: The Terminal tab

**Files:**
- Create: `crates/pulpo-desktop/src/terminals.rs`
- Modify: `shell.rs` (Terminal tab body, tab activity dot, the "+" button enabled), `keys.rs` (⌘T, ⌘W), `layout.rs`
  (terminal splits per workspace), `model.rs`, `term_view.rs` (input wiring)

**Interfaces:**
- `pub enum Node { Leaf(String /*tag*/), Split { down: bool, a: Box<Node>, b: Box<Node> } }`, serde-persisted per
  workspace in `layout.json` as `terminals: BTreeMap<u64, Node>`.
- `pub fn add(tree: Option<Node>, tag: String) -> Node`, Pulpo's rule:
  - the first terminal is the whole tab;
  - the second goes below it;
  - the third splits the bottom one side by side;
  - then each new one splits the last leaf, alternating direction.
- `pub fn remove(tree: Node, tag: &str) -> Option<Node>` collapses the parent split.
- `pub fn arrange(tree, live_tags) -> Option<Node>` drops leaves whose terminal is gone and adds live terminals
  missing from the tree (reopened shells).
- The Terminal tab renders the tree with gpui-kit resizable splits (`h_resizable`/`v_resizable`; sizes not
  persisted in this slice, `shortcut:` comment). Each leaf is a pane:
  - a header (pane_header height is not needed: a compact 28px header) with the title (from `TermInfo.title`, else
    the cwd's folder name), a working dot (our spinner style, or a small dot), and ×;
  - the `TermView` below.
- Wiring:
  - **Focus:** clicking a pane focuses it. The focused `TermView` takes keys (through `term_input::key`), and
    ⌘ shortcuts pass through to the app.
  - **⌘C / ⌘V:** copy the selection (a `Copy` request, then the clipboard), or paste through `term_input::paste`.
  - **Mouse:** drag selects (`Select`); double-click selects a word, triple-click a line. When the program asks
    for mouse reporting, mouse events go through `term_input::mouse` instead.
  - **Wheel:** through `term_input::wheel`.
  - **⌘-click** on `http(s)://...` opens it (`open <url>`).
  - **Watch:** sent for the terminals of the workspace on screen while the Terminal tab is visible. Otherwise
    none, so no frames flow.
- "+" and ⌘T send `Spawn` (rows and cols from the last known pane size or 24×80) and add the tag when `Spawned`
  arrives. ⌘W or × sends `Close` for the focused pane.
- Lazy first shell (ruling S2-5).
- **Tab activity dot:** on the Terminal tab label when that tab isn't visible. A spinner-style pulse when any
  terminal of the workspace is working; a magenta dot when one is unread. Viewing it sends `Seen`.
- Sidebar rows: none in this slice. Workspace-level marks come in a later slice.

- [ ] **Step 1: Write the failing tests:**
  - `add_follows_pulpos_layout_rule` (1, 2, 3, 4 leaves with the expected shapes);
  - `remove_collapses_the_parent`;
  - `arrange_drops_gone_and_adds_new`;
  - `layout_keeps_the_splits_per_workspace` (round trip);
  - headless:
    - `plus_spawns_and_the_new_terminal_appears_below` (recorder link: `Spawn` sent; feeding `Spawned` + `Terminals`
      gives a 2-leaf tree);
    - `cmd_w_closes_the_focused_terminal`;
    - `typing_in_the_focused_pane_sends_input_bytes`;
    - `the_tab_shows_a_dot_while_a_hidden_terminal_works`.
- [ ] **Step 2: Implement until they pass.** `make test`. Render offscreen a workspace with three terminals in the
  split layout, one working, to `.../scratchpad/terminals.png`, and check that the alignment, the one icon size and
  the one text size hold.
- [ ] **Step 3: Commit.** "Run a workspace's terminals in the Terminal tab, split the Pulpo way"

---

### Task 12: Spec and polish

**Files:**
- Modify: `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md` ("Architecture": the single emulator in the
  server and frames to the app, ruling S2-1; "Terminal tab": what shipped; the upgrade replay limit),
  `docs/superpowers/plans/2026-11-25-slice-1-followups.md` (add this slice's deferred items).

- [ ] **Step 1: Update the spec and the follow-ups.**
- [ ] **Step 2:** `make test` pristine, then `make docker`.
- [ ] **Step 3: Commit.** "Describe terminals as they shipped"
