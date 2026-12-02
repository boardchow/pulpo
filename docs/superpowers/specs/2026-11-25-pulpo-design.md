# Pulpo: design

Date: 2026-11-25. Status: reviewed, waiting for the owner's approval.

## Intent

Pulpo today is a Mac terminal app (Rust, ratatui) that runs coding agents side by side, each in an isolated
workspace. Claude Desktop's Code tab now does most of what Pulpo does, with a nicer UI: a chat with the
agent, terminals beside it, the changes as one scroll with line comments, a file browser, and a pull request
it watches (new comments and CI failures reach the agent on their own).

The catch is that it's Claude only, and closed. The owner wants the same experience in an app they own, so
they can:

- run any agent: Claude, Codex and Gemini today, whatever ships tomorrow;
- add their own integrations later (Linear first);
- keep only what they use, without the rest.

The app is a native macOS GUI in Rust with GPUI and gpui-kit, first built in its own repository
(`pulpo-desktop`). Since 2026-11-29 it is Pulpo: it replaced the Pulpo TUI in the `pulpo` repository, whose old
code lives on the `tui` branch.

### The day it serves

1. Pick a repository, click "New workspace" (isolated or in the repo folder), pick an agent.
2. In the chat, run a skill (`/builder:start`) and paste a Linear ticket. The agent works.
3. Watch the Changes tab while it works. Comment on lines, send the comments to the agent as one message.
4. Run what the agent suggests in a terminal beside the chat. Usually one terminal, sometimes two or three
   (the app running, gcloud, gh).
5. Now and then, open Files to find or quickly edit, create, rename or delete a file by hand.
6. The agent commits and opens the PR (through the owner's skills). From then on the app watches the PR: a
   new review comment or a failing CI check arrives in the chat, and the agent proposes what to do.
7. The sidebar shows each workspace's state and its PR (approved, merged), so progress is visible at a glance.

## Goals

- One window: sidebar of workspaces, a chat with the workspace's agent, and a tabbed panel (Changes, Files,
  Terminal).
- Any ACP agent, configured in a file, no code per agent.
- Real isolation per workspace, including Docker: an agent's migration never touches another workspace or main.
- Agents and terminals keep running when the app quits, crashes or is rebuilt.
- PR status and PR feedback (comments, CI failures) delivered into the chat automatically.
- As pleasant as Claude Desktop, in Pulpo Dark colors.

## Non-goals (for this MVP)

- Linear view or any ticket integration in the UI. Tickets are pasted; agents use their own Linear tools.
- Review approvals, "N to review" counters, hunk marks (Pulpo has them; Claude's simpler model wins).
- A settings screen, themes other than Pulpo Dark, Linux or Windows.
- Running agents in VMs or containers.
- A terminal-in-tabs mode or showing Changes and Terminal at the same time.
- Git operations in the UI (commit, push, open PR). Agents and the owner's skills do git.

## Anti-goals (a failure even if it works)

- Being tied to one vendor's agent.
- Quitting or rebuilding the app kills agents mid-task.
- One workspace's agent breaking another's database, containers, ports or files.
- Feature creep: every feature here earns its place in the day above.
- Feeling slow: long chats, big diffs, or busy terminals that stutter.

## Constraints

- macOS 15+, Apple Silicon and Intel. Rust 1.92+ (gpui-kit's minimum).
- gpui-kit 0.11 on its crates.io GPUI snapshot (`gpui-pre`). No dependency on Zed's git repository, no
  overriding GPUI versions.
- MIT license, like Pulpo. Zed's own crates (`terminal`, `terminal_view`, the agent panel) are GPL-3 and must
  not be copied. `alacritty_terminal` and gpui-kit are Apache-2.0 and fine.
- Coexists with the Pulpo TUI on the same machine until it retires (see "Coexistence").
- ACP adapters for Claude and Codex are Node packages run with `npx`; Node is a prerequisite.
- The repository adopts Pulpo's `AGENTS.md` coding rules (smallest complete change, almost no comments, no em
  dash). *(Builder's call how to adapt the file.)*

## Approaches considered

### How the conversation is shown

| Option | Trade-off |
|---|---|
| **Native chat over ACP (picked)** | A real chat UI with tool cards, diffs, permission buttons and attachable context; status comes exactly from the protocol. Limited to what ACP and each adapter expose. |
| Agent CLI inside a terminal (Pulpo's model) | Every CLI works the day it ships, full fidelity. The "conversation" is just a terminal, and the app only knows what hooks tell it. |

Picked because a native chat is the point of the app, and ACP is the open standard that Claude (adapter),
Codex (adapter) and Gemini (native) all speak. A terminal stays one click away for anything an adapter lacks.

### Where agents and terminals live

| Option | Trade-off |
|---|---|
| **Background server (picked)** | Agents, terminals and the PR watcher survive quitting and rebuilding the app. More plumbing, but Pulpo already solved it. |
| Everything in the app process | Simpler. Quitting stops agents mid-task; resuming depends on each adapter. |

Picked because the app will be built with itself: without a server, every rebuild kills the agents writing it.

### Relation to Pulpo

| Option | Trade-off |
|---|---|
| **New repository, replaces Pulpo over time (picked)** | Free to shape the server around chats. Pulpo's non-UI code is ported. |
| One repository, shared core, TUI and GUI as two clients | Both see the same terminals, but every server change must keep the TUI working, and the TUI needs an answer for chats. |

### Isolation

| Option | Trade-off |
|---|---|
| **Pulpo's model: worktree + own Compose project + own DB copy + own ports (picked)** | Seconds to create, already built and tested, solves the shared-migration problem. Native host services and localhost cookies stay shared. |
| A VM per workspace (OrbStack, Lima, Apple `container`) | Total isolation, but slow to start, GBs each, credentials and the agent itself must live inside. |

### Terminal emulation

| Option | Trade-off |
|---|---|
| **`alacritty_terminal` + own GPUI element (picked)** | Proven under GPUI (Zed), reflow on resize, full VT, Apache-2.0. The drawing element is ours to write. |
| Port Pulpo's `vt100` code | Reuses snapshots and input encoding, but no reflow on resize and weaker emulation. |
| Ghostty's `libghostty-vt` | Best emulation, but a C library from a Zig build with a young API. |

### Review model

Claude's (picked): read, comment on lines, send. Pulpo's approvals and counter are dropped.

## The design

### Architecture

```
Pulpo.app
├── app (GPUI + gpui-kit)        the window; a client of the server
└── server (`serve`)             owns everything that runs
    ├── workspaces               registry, worktrees, Compose, ports, scripts   (ported from Pulpo)
    ├── terminals                PTY + alacritty_terminal per terminal, the only emulator   (PTY code ported)
    ├── chats                    one ACP connection per chat, the transcript
    ├── changes                  diff against the branch's base, file watching
    └── PR watcher               `gh` polling per workspace with a branch
```

- One server per user account, on a Unix socket in the app's state folder (0600 in a 0700 folder), held by a
  `flock`. The app starts it if it isn't running, detached in its own session so it outlives the app.
- Several windows may attach at once; the last resize of a terminal wins.
- **Upgrade in place** (Pulpo's design): the server reports its binary's path and build time; an app from the
  same path built later asks it to upgrade. The server stops its readers, writes down every terminal (master
  fd, pid, size, a 4 MB raw output buffer) and every chat (adapter pid and pipes, session id, transcript position), checks the
  new binary can read that, then `execve`s itself with `--resume`. Agent processes and terminals stay its
  children throughout. If the check or exec fails, it carries on as it was.
- **Terminals**: the emulator (`alacritty_terminal` 0.26) runs once, in the server. The server streams screen
  frames and the app only draws them. A frame holds the changed lines only, at most one per terminal every 16 ms,
  as JSON inside the binary OUTPUT frame. Each client's queue is bounded at 32 MB; a client that falls behind is
  dropped. An upgrade hands over the PTY fds and replays the 4 MB buffer into the new emulator, then nudges
  full-screen programs to redraw. Scrollback older than that buffer is lost across an upgrade. After a server
  restart terminals reopen as fresh shells, listed in `terminals.json` in the server folder; a nested server
  keeps its own.
- **An upgrade waits until every chat is idle** *(my call)*: no turn running, no permission request pending, no
  partial message on the pipe. An ACP connection mid-turn has protocol state (open requests both ways) that
  can't be handed over, but an idle one is just two pipes: the new server builds a fresh connection over the
  same fds. The app shows nothing while an upgrade is pending (the owner found it confusing, 2026-11-27). The
  upgrade runs as soon as they're all idle. In the self-hosting case (an agent runs `make
  install` inside its turn), it lands seconds after that turn ends. The server protocol stays
  backward-compatible across adjacent builds, so a newer app works with the older server meanwhile.
  This means the chats slice uses the `agent-client-protocol` crate as it is.
- **Idle exit**: a minute after the last terminal, chat, window and running script are gone.
- **Nesting**: an app started inside one of its own terminals uses a separate nested server.
- The server crate and the app crate live in one Cargo workspace; the protocol between them is a shared crate.
  The handshake (`Hello`, `Upgrade`) never changes shape, so any two builds can upgrade each other. *(Message
  encoding is the builder's call; Pulpo uses length-framed messages plus raw terminal output frames.)*

### Folders

- State folder: `~/.local/state/pulpo/` (server socket, registry, transcripts, layout, logs).
- Config folder: `~/.config/pulpo/` (agents, projects, per-repository settings in `repos/<repo>.toml`).
- Workspaces folder: `~/.pulpo/workspaces/<repo>/<name>`.
- Port range: blocks of ten from 30000 (the TUI used 20000).
- `.worktreeinclude` in the repository.

### Workspaces

A workspace is one isolated place for one agent, like a session in Claude Desktop: one chat, its terminals,
and its checkout. It is listed in the sidebar under its repository.

**Kinds**

- **Isolated** (default): a git worktree on its own branch, plus its own Compose project, its own database copy
  and its own block of ports.
- **In the repo folder**: the repository's own checkout, no isolation, for quick questions. Several such
  workspaces may share the same folder.

**Creating** ("+ New workspace", ⌘N) is a page, like Claude's new session screen (the owner's choice, 2026-11-26):
the sidebar stays, and the rest of the window shows the pulpo above one card. The sidebar's "New workspace" row is
selected while it shows; Esc, picking a workspace or creating one leaves it. With no workspace at all it is what
the window shows. Dialogs are kept for alerts, like the delete confirmation.

- Repository: a list in the card, the name with its folder muted beside it and a check on the chosen one: the
  five most recently used repositories, then "Open folder…", which opens the macOS folder picker; the folder picked
  goes first and is chosen.
- Isolated: a switch, off by default (the workspace is then the repo folder). On, it shows:
  - Name.
  - Branch: optional; defaults to `<user>/<name>`.
- Agent: the first in `agents.toml`; the picker shows only when there is more than one.
- Create, in the card's footer with the Isolated switch; Enter creates too.

The workspace appears at once and sets up in the background, showing a spinner and then an alert icon if it
failed. While the current workspace is creating, setting up, removing or failed, the main area (where the chat
will be) shows its log live instead; once it's ready the chat returns, with the composer focused unless the keys
are elsewhere, and a "Setup log" button in the title bar reopens the log (ANSI codes stripped, the last 5000 lines).

**What is ported from Pulpo's `worktree.rs`, keeping its behavior**

- The default branch from `origin/HEAD` (else `main` or `master`), fetched with a 5 s limit.
- The branch name rules and refusal of a branch with its own commits.
- `git worktree add --lock`, every git call with `GIT_TERMINAL_PROMPT=0` in its own session.
- Includes: `.env*` (not examples), `.worktreeinclude`, the settings' include globs, the Rails guesses; cloned
  with `clonefile`.
- The port block, `PULPO_PORT`, `COMPOSE_PROJECT_NAME`, `PULPO_WORKSPACE_*` in every terminal's and agent's
  environment.
- The Compose override that mounts main's `.git` read-only into containers.
- Setup: submodules, main's images tagged, main's database copied by streaming a dump, `docker compose up -d`,
  the setup command.
- Recipes, as Pulpo does them today:
  - the guess (compose file; otherwise the lockfile's install);
  - then the owner's per-repository TOML file in the config folder, written commented-out the first time.

  Scripts come only from the owner's own config folder, never from the repository, so nothing needs a trust
  prompt. Pulpo dropped its trust prompt and Conductor layers for that reason (commit 12ba337), and the app
  follows.
- Removal: the warning about what would be lost (uncommitted changes, commits not on any remote), teardown,
  `compose down -v`, untagging, worktree removal, deleting the branch only if it's still at its start, the
  override, the registry entry. If Docker fails, nothing more is deleted and the log is shown.

**Deleting** a workspace ends its chat and terminals, then runs removal as above. Deleting an "In the repo
folder" workspace only ends its chat and terminals.

### Agents

Agents are entries in `~/.config/pulpo/agents.toml`. The first run writes Claude alone (the owner's
choice for the first chats slice); Codex and Gemini come later as more entries, shown commented out in the file:

```toml
[[agent]]
name = "Claude"
command = "npx"
args = ["-y", "@agentclientprotocol/claude-agent-acp"]
resume = ["claude", "--resume", "{session}"]

# [[agent]]
# name = "Codex"
# command = "npx"
# args = ["-y", "@agentclientprotocol/codex-acp"]

# [[agent]]
# name = "Gemini"
# command = "npx"
# args = ["-y", "@google/gemini-cli", "--experimental-acp"]
```

Fields: `name`, `command`, `args`, optional `env` and `resume`. Package names and flags change; the builder verifies
the current ones when writing the defaults. Adding an agent is editing this file; no code names an agent. The New
workspace page shows an agent picker once there is more than one.

### Chats (ACP)

The server is the ACP client, using the official `agent-client-protocol` Rust crate. Each workspace has one
chat, started as soon as the workspace's folder exists, while its setup runs, so the agent is ready when the
setup ends (about 1.6 s for Claude's). It gets no prompt and no pull request feedback before the workspace is
Ready, so it never runs commands before the workspace's environment exists; a failed setup stops it. The app
keeps a just-set-up workspace on its setup log, titled "Starting Claude", until its agent is ready. A server started inside one of Pulpo's terminals (a development
build) starts a chat only when its app first shows it, and its chats don't keep it from exiting when idle.

- The server spawns the agent's command in the workspace's folder, with the environment a terminal of that
  workspace gets, and talks ACP over its stdio. `initialize`, then `session/new` with the workspace folder as `cwd`.
- The agent is fixed for the life of the chat. To use another agent, make another workspace.
- **Agents keep running** for as long as their workspace exists, idle or not (the owner's choice). PR feedback
  reaches them at once. Resuming is only a recovery path, after a reboot or a crash. With agents always
  running, the server's idle exit only happens once no workspace has a chat or a terminal.
- **Client capabilities** *(my call)*: the MVP does not offer the ACP file system or terminal capabilities.
  Agents read, write and run commands with their own tools, which they all have; their tool-call updates still
  carry the diffs and output the chat shows. Offering them later is additive. One vendor extension is
  declared: JetBrains' `asyncTasks` and `nativeSubagentSessions` (`_meta.jetbrains.air`), the only way
  Claude's adapter tells a client about background commands, the turns it starts by itself, and when a
  subagent ends. Each subagent then runs in a child session: the chat shows it as a tool call that holds what it
  said once it ends, its tool calls inline, and lists it as background work until then. Being an AIR client also titles a
  single-question prompt "Asking for your input" (the question stays in its content).
- **The transcript** is kept by the server: every prompt and every `session/update` in order, persisted per
  chat. A window attaching gets its newest entries, up to 16 MB, then live updates; older entries stay in the file
  and the chat starts with "N earlier messages not shown". History never depends on the adapter.
- **After a reboot or server death**: on next start, chats reattach with `session/resume` when the agent
  advertises it, else `session/load` when it advertises `loadSession`, else the chat shows its transcript read
  only with a "Continue in a new session" button (a new session in the same workspace).
- **Reset conversation**: a button in the title bar, left of Setup log, asks to confirm, then starts the chat
  over on a new session. A new session always shows an empty chat; the old messages stay in `transcript.jsonl`.
  The composer keeps its model, effort and mode, disabled, until the new agent answers, and a message sent
  meanwhile waits for it.
- **Status**, from the protocol:
  - *starting*: the agent is starting and has no session yet;
  - *failed*: the agent could not start or exited on its own, with its error, a Retry button and, when the chat
    has a session, "Continue in a new session";
  - *working*: a prompt turn is running;
  - *waiting*: a permission request is pending;
  - *to read* (magenta): a turn ended and the owner hasn't looked since;
  - *quiet*: otherwise.

  The sidebar and the notifications use these.

**What the chat view shows**

- The owner's messages, and the agent's streamed replies rendered as Markdown with highlighted code blocks.
- Tool calls as compact, collapsible cards: kind and title, status; an edit shows its diff inline; a command
  shows its output.
- The agent's plan, when it sends one, as a checklist that updates in place.
- **Command blocks**: a shell code block (`bash`, `sh`, `shell`, `zsh`, `console`) in the agent's reply gets two
  icon buttons on its right, like Claude's:
  - **Run** (a play icon) types the block into the terminal the owner last used in that workspace and presses
    Enter, then shows the Terminal tab. If that terminal is busy (a program other than the shell holds its
    foreground, read from the PTY's foreground process group *(my call)*), or there is none, it opens a new
    terminal and runs it there.
  - **Copy** puts the block's text on the clipboard.
- Permission requests as a card with the options the agent offers (allow, always, reject), answered with a
  click.
- A model picker and a mode picker in the composer when the agent offers them.
- A composer with:
  - `/` autocompletion of the agent's advertised commands, so the owner's skills are a few keystrokes; a
    completed command shows as one accent-colored token and is sent as plain text;
  - `@` to attach a file from the workspace;
  - images by paste, 5 MB at most each;
  - Enter to send, Shift-Enter for a new line;
  - a stop button while a turn runs (`session/cancel`), also Esc in the composer;
  - a draft kept per workspace, chips included;
  - a footer of model, effort, mode, context and Watch PR, evenly spaced on the left, and on the right the
    send or stop button, with "N in background" just before it while the agent's background work runs (its
    descriptions in a tooltip).
- While a turn runs, a line above the composer shows three dots pulsing in a wave and the seconds since the
  agent got busy: "12s · Working", or "12s · Waiting for you" while a permission waits.
- Messages sent while a turn runs are queued and sent when it ends. *(My call.)* Like Claude's, a queued message
  shows above the composer, captioned "Queued", and joins the transcript only once it is sent. Hovering it shows
  Send now, which hands it to the running turn (Claude's adapter's `_session/steering`) or, for an agent without
  steering, stops the turn and sends it next, Edit, which takes it back into the composer with its chips, and
  Remove. If the agent stops first, the queued messages are added to the transcript with a "Not sent" note so
  they can be sent again.

### The screen

```
┌──────────────┬─────────────────────────────┬──────────────────────────────────┐
│ + New        │ pulpo / fnd-412 · PR #88 · ● CI running · 2 comments            │
│              ├─────────────────────────────┬──────────────────────────────────┤
│ PULPO        │ Chat                         │ [Changes 4] [Files] [Terminal ●] + │
│ ● fnd-412 #88│                              │                                    │
│ ● fix-scroll✓│  ...                         │  src/acp/session.rs  +84 −0        │
│ BACKBONE     │                              │  12 + pub fn start(...)            │
│ ○ esim merged│                              │     [comment] Kill the child...    │
│              │ [Message Claude…   @  Sonnet]│                                    │
└──────────────┴─────────────────────────────┴──────────────────────────────────┘
```

The mockup the owner approved is `docs/superpowers/mockups/layout.html`.

- **Sidebar** (left): "+ New workspace" on top, then the workspaces grouped by repository.
  - Each row: a state dot in plain colors (working: the accent, blinking; waiting for a decision or a turn not read yet: vivid pink `#F2559E`; failed: red; none while quiet or starting), the name, a PR
    badge (`#88`, approved, changes requested, merged, closed, CI failing).
  - Right-click a row: rename, open in Finder, delete. On hover (or while ⌘ is held) its ⌘1-⌘9 shows left of the state dot, which stays at the far right.
  - Each row starts with its kind: a worktree icon for an isolated workspace, a folder for one in the repo folder.
  - A project's header (its name, small and muted, then a chevron) folds or unfolds its workspaces; the folded
    projects are remembered.
  - Rename changes only the name shown *(my call)*. The branch, folder, Compose project and environment keep the
    name the workspace was created with. Renaming those is risky (open PR, volumes, running processes) and
    isn't worth it.
  - The app follows Pulpo's ordering: a workspace moves up when it starts waiting or working and stays put when
    it calms down.
- **Top row**: no separate title bar. Each column's top is one row of the same height, with one bottom border and
  the column dividers running through it; empty parts move the window and a double click zooms it. The sidebar's
  top holds the traffic lights ("+ New workspace", with ⌘N on hover, comes right below). The main column's top
  shows the workspace (with its repository, muted, when several are listed), then the checkout's current branch
  (read live, the short commit when detached) as a quiet chip with a branch icon,
  "Connecting..." when disconnected, and on the right the setup status (spinner or alert), the Setup log or close
  button, and the show-panel button while the panel is hidden. The panel's top holds its tabs. Later in the main
  column's top: the PR number (click opens it on GitHub), CI state,
  unresolved comment count.
- **Chat** (middle): as above.
- **Right panel** with browser-style tabs **Changes · Files · Notes · Terminal** (an icon and a label each, the active one on a
  subtle rounded background) and **+**. One tab visible at a time; each workspace keeps its own. Notes holds a workspace's notes as cards: Enter in the
  field on top adds one, a click edits it (Enter saves, Esc cancels, emptied means deleted), and its hover buttons
  delete it or add it to the prompt, where it rides as a card like a comment and leaves the list once sent. A third
  opens New workspace set to Isolated and named after the note; once that workspace is set up, the note moves into
  its prompt and its Notes tab opens. Kept in
  `notes.json` in the workspace's chat folder, so they go when the workspace is deleted. Between the chat and the panel, a draggable
  divider; its position is remembered. *(My call.)*
  - At the right of the tab strip, expand gives the panel the whole content area (sidebar and chat hidden, the tabs
    inset past the traffic lights) until pressed again, and hide collapses it so the chat takes the space; a button at the right of the main column's top shows it again. The
    panel's state is remembered.
- **Terminal tab indicator**: a spinner on a terminal's tab while it prints on its own, a magenta dot when it
  finished or rang the bell, until its tab is opened. *(My call.)*
- **Empty state** (no workspace yet): the New workspace page.

### Changes tab

Claude Desktop's model.

- Shows what the workspace's branch changed: against the merge-base with origin's default branch (Pulpo's
  `review::base`), plus uncommitted and untracked files. On the default branch itself, uncommitted changes
  only.
- One scroll: each file as a header (path, +/− counts in green and red, collapse toggle) followed by its diff,
  unified, with context lines and folded unchanged runs that expand on click. Syntax highlighted. Long lines
  wrap; nothing scrolls sideways.
- A file tree, hidden by default, toggled from the panel's header or ⌘⇧B; clicking a file scrolls to it. The
  expanded panel always shows it, without the toggle. It marks the file at the top of the scroll.
- **Comments**: a + shows in its own column on the hovered line, as in Claude Desktop. Click it to comment on
  that line, or drag from it to comment on a range; clicks and drags in the code only select text. Saving a
  comment hands the keys to the composer. Comments are drafts kept per workspace while the server runs. When a file changes, a comment moves to where its lines went, or
  is marked outdated.
- **Comments go straight to the prompt**, as Claude Desktop does: each saved comment shows as a card in the
  composer and stays in the diff, labeled "Lines 33–35 · Added to prompt". Removing it from either place
  removes it from both. Sending the message puts the comments first (each with its file, line numbers and the
  quoted lines), then the typed text, and clears them; a typed /command stays first.
- Refreshes live as the agent edits. The build polls git every 2 s instead of watching files, and parses the
  patch again only when it changed. *(Built that way.)*
- The counter on the tab is the number of changed files.
- **Commits**, as in Claude Code desktop: at the bottom of the tree's column, a folding "Commits" section with
  the count on the right, then "All changes" (selected by default) and one row per commit since the base,
  newest first: the subject on one line, then muted `77c8269 · Valentin · 1m ago`. Clicking a commit shows
  only its diff; "All changes" goes back. The section hides with the tree and when the branch has no commits.

What the build decided:

- Comments live in the server, per workspace, and survive app restarts and upgrades (not a server restart).
  The app keeps no copy: it sends the whole list on each change and shows what the server sends back.
  A draft being written stays with its workspace.
- The diff is gpui-kit's `Diff`. Added and removed lines use its success and danger tint, about one step off
  Pulpo's own added and removed colors.
- A refresh keeps the line under the pointer in view instead of the exact scroll offset, since `DiffState`
  does not expose its offset. The tree finds the file at the top from where file headers are drawn each frame
  (a header that vanished went past the nearer edge).
- The + lives in the kit's gutter marker column, moved before the line numbers and kept even without markers by
  a small local patch of gpui-kit's components (`vendor/gpui-component`), since the kit's own add button sits
  over the code. Files are listed in the tree's order, folders first. Saving a comment in the expanded panel
  keeps the panel and its focus.
- A drag from deleted into added lines comments on the added side, from the line that replaced the first
  deleted one.
- The file tree folds a folder that holds only one folder into one row, as Pulpo's TUI does. Its state is
  saved in the layout like the panel's.
- Commits (owner, 2026-11-27): the same 2 s poll reads the branch patch (it moves comments and sets the tab
  counter, whatever is selected), `git log base..HEAD -- .`, and the selected commit's `sha^..sha` diff with
  the same flags and cap. A commit on no remote takes comments (owner, 2026-12-02): each keeps its commit's
  short sha, shows only on that commit, never moves (a commit's diff never changes) and reaches the agent as
  `path:line in commit <sha>`. Once its commit leaves the branch (amend, rebase), a comment or draft goes back
  to the branch's diff and follows its lines there. A pushed commit says Pushed and takes no new comment.
  A commit that vanished (amend, rebase) goes back to All changes, as does a workspace switch. With the tree
  hidden, a muted line above the diff names the commit shown. The list scrolls past half the column; whether
  it is folded is not saved. *(Folding and the line above are my calls.)*
- Blame (owner, 2026-12-02): a muted line under the code names who last changed the line, with the age and
  subject of that commit, or says Not committed yet (an untracked file too). In Changes it stays drawn, empty
  while loading so the diff doesn't jump, for the selected line, else the hovered one,
  from `git blame` of the working tree, the base (deleted lines), the picked commit or its parent; in Files it
  is the cursor's line, hidden while the file has unsaved edits, read on open and save, and again when the
  file or HEAD moves.
  The kit's editor and diff can't draw text at a line's end, so the line sits under the code.

### Files tab

- A tree of the workspace's whole folder, lazily loaded: gitignored entries show dimmed, only `.git` is hidden;
  filtering and searching skip gitignored files.
- One field above the tree, Claude Desktop's pattern: **"Filter, or ? to search"**.
  - Typing filters the tree to matching file names, fuzzy (nucleo, as in Pulpo's `search.rs`).
  - Starting with `?` searches inside files instead: matching lines grouped by file, each opening the file at
    that line.
  - Esc clears it. ⌘P focuses it from anywhere, opening the Files tab.
- ⌘F in an open file finds within it.
- Opening a file shows it in gpui-kit's `Editor` (highlighting, gutter). ⌘S saves. A file changed on disk while
  open and unmodified reloads; if modified, a bar offers to reload or keep.
- Right-click on the tree: New file, New folder, Rename, Delete (to the macOS Trash).

What the build decided:

- The field and the tree sit in a 220 px column on the left of the tab, the open file fills the rest, the same
  split as Changes with its tree shown. With no file open the right side says "Open a file from the tree".
- The tree shows every file, as any editor does: gitignored ones (`.env`, `target/`) in the dim color, dotfiles
  too; only `.git` never shows. Filtering and searching skip gitignored files, as VS Code does by default.
- Filtering shows the best 500 matches as a fully expanded tree; Enter opens the best one. Searching needs 2
  characters, is literal and smart-case (lowercase ignores case), stops at 500 lines, and skips binary files and
  files over 1 MB.
- A file over 1 MB, a binary file or one that isn't UTF-8 does not open in the editor; the right side names why.
- The open file is kept per workspace while the app runs, not across restarts. Quitting with unsaved edits asks
  first.

### Terminal tab

- A workspace's terminals, drawn by an element we write from the screen frames the server sends: cells grouped
  into runs, cursor, scrollback, selection and copy. The emulator is not in the app.
- One terminal per tab (the owner dropped Pulpo's splits, 2026-11-26): the first is the **Terminal** tab, each
  further one gets its own tab after it, "Terminal 2", "Terminal 3", in the order they opened. One terminal shows
  at a time. The tab strip scrolls sideways when the tabs don't fit; expand and hide stay in place.
- **+** (or ⌘T, which also opens the Terminal tab) adds a shell in the workspace's folder, with the workspace's
  environment, opens its tab and focuses it. Clicking a terminal's tab shows and focuses it.
- The first terminal can't be closed. The others show a × on hover inside their tab, like the Setup log tab; that
  or ⌘W closes one (Pulpo's stop sequence: Ctrl-C, wait, hang up the process groups). When the shown terminal
  closes, the first one shows. If the first terminal's shell exits, the next becomes the first.
- A terminal you are not looking at that works shows a spinner on its tab's icon, one that finished or rang the
  bell a magenta dot, until you open it.
- A workspace gets its first shell lazily, when it becomes current and has none.
- A terminal watches the server only while it is visible.
- Keys: ⌘C copies the selection, ⌘V pastes, everything else goes to the program. Option is Meta (it sends Esc
  before the key). Dead keys and IME composition work.
- Mouse: click and drag select; double click selects a word, triple click a line. A program that asks for mouse
  reporting gets the mouse, and Shift bypasses it to select. The wheel scrolls the history, or sends arrow keys
  in the alternate screen. ⌘-click opens a URL.
- After a server restart or a reboot, terminals reopen as fresh shells in their folders. Nothing is re-run.

### PR watcher

In the server, using the `gh` CLI (the owner's existing GitHub login).

- Built early (owner, 2026-11-27): when the shown workspace's branch has an open or draft pull request, a GitHub
  button at the left of the panel header's right-hand buttons opens it in the browser, and so does ⌘⇧G.

- For each workspace with a branch, poll `gh pr view <branch> --json ...` about every 30 s while the app or any
  workspace is alive. Back off on errors and when nothing changed for a while. *(Exact cadence is the builder's
  call.)*
- **Shown** in the sidebar badge and the title bar:
  - PR number, draft or open, review decision (approved, changes requested), merged, closed;
  - CI rollup (pending, passing, failing);
  - unresolved comment count.
- **Delivered to the chat** *(my call on the details)*:
  - new review comments, review bodies and conversation comments on unresolved threads;
  - checks that turn to failing, once per check per head commit.
- **Who counts.** Each delivery starts an agent turn with the owner's credentials, so a comment from a stranger
  on a public repository would be a prompt-injection path. Only comments from these authors are delivered:
  - authors whose association is owner, member or collaborator;
  - bot accounts (Copilot, CodeRabbit and other review bots, CI bots).

  Comments from anyone else are counted in the title bar but not sent to the agent. The owner's own comments
  are not delivered either. Author association and thread resolution need GitHub's GraphQL API, through
  `gh api graphql`; plain `gh pr view --json` doesn't return them.

  Each is sent as one message to the agent saying what happened (who, where, the text, or the failing check
  with a link and the log's tail when `gh` can fetch it). It asks the agent to propose what to do and not to
  push without the owner. If a turn is running, it's queued until it ends. Delivered items are remembered so
  none is sent twice, across restarts.
- On by default for every workspace with a PR. A per-workspace toggle in the sidebar menu turns it off.
- A merged or closed PR stops the polling for that workspace (one last update).

What the build decided:

- One `gh api graphql` call per poll reads the branch's newest pull request with its state, review decision,
  CI rollup and checks, review threads, reviews and conversation comments (one page of each), and the viewer.
  It runs on one worker thread in the server, one workspace at a time.
- Every 30 s; after 10 polls with nothing changed, every 2 minutes; on an error, doubling up to 5 minutes. The
  end of a turn polls that workspace at once (the agent may have just pushed or opened a PR). A merged or closed
  PR is not asked about again until the branch changes. A gh error keeps the last state shown.
- Bots are authors GitHub types as `Bot` or whose login ends in `[bot]` (Copilot and github-actions come as
  `Bot` with association `CONTRIBUTOR`).
- All new items found in one poll go to the agent as one message, so a review with ten comments is one turn.
  A failing GitHub Actions check carries the last 15 lines its failed log printed, without GitHub's echo of the
  step's script, timestamps and color codes.
- The first time a workspace sees a pull request (a new one, or another after a branch switch), everything
  already on it is recorded as delivered without sending: old reviews never flood an agent.
- A delivery a chat can't take (no agent running, starting, read-only) waits for a later poll.
- The toggle, "Send pull request feedback to the agent" in the sidebar menu and "Watch PR" and a small switch after the composer's pickers (shown while the pull request is open or draft; the switch takes the accent when on, gray when off), stops deliveries only; the badge,
  title bar and notifications keep updating. Feedback that arrives while it is off is never sent later.
- Delivered ids, the toggle and the last pull request seen per workspace live in `pulls.json` in the state
  folder, so a server restart or upgrade shows the badge at once. A detached HEAD (mid-rebase) keeps the last one.
- The sidebar badge is one 14px icon before the status dot (the owner asked for it smaller than the 16px icons):
  the glyph says open, draft, merged or closed; the color says what needs the owner (red when changes
  are requested or checks fail, green when approved, GitHub's purple when merged, gray otherwise); the tooltip says it in words. The title bar shows
  the same icon and `#12` in a chip like the branch's (a click opens the pull request), then what applies in
  muted text: `Approved · Checks failing · 2 unresolved`.

### Notifications

Native macOS notifications, only while the window isn't focused:

- an agent waits for permission or finishes a turn;
- a PR gets a new comment, a failing check, an approval, or is merged.

Clicking one opens the workspace. At most one per workspace every 10 s.
*(Requires the app bundle to be signed; ad hoc signing for local builds.)*

What the build decided:

- GPUI's own `UNUserNotificationCenter` support posts them; outside the app bundle (`cargo run`) there are none.
- "Waiting for you" when a chat turns waiting, "finished" when it turns to read; a turn that ends with another
  prompt queued doesn't notify. PR news: `#12 has a new comment` (any author), `has a failing check`,
  `was approved`, `was merged`. The title is the workspace's name as the title bar shows it.
- The first lists after the app starts or reconnects never notify. The 10 s limit is shared by agent and PR
  notifications of a workspace; one per workspace stays in Notification Center, the newest replacing the older.

### Keys

- ⌘N new workspace, ⌘1–9 switch workspace, ⌘⇧↑ / ⌘⇧↓ previous / next workspace.
- ⌘T new terminal (opening the Terminal tab), ⌘W close the focused terminal.
- ⌘⇧C, ⌘⇧F, ⌘⇧N, ⌘⇧T the Changes, Files, Notes, Terminal tabs. ⌘⇧B shows or hides the changed files tree, ⌘⇧G opens the
  pull request. ⌘B shows or hides the sidebar (a button by the traffic lights does too), ⌘. the panel, ⌘⇧E expands it, ⌘⇧L opens or
  closes the Setup log. A View menu lists them.
- Every control that has a shortcut shows it in its tooltip, taken from the key bindings so it never drifts. The
  sidebar shows ⌘1–⌘9 on a workspace row when you hover it, and on all of them while ⌘ is held.
- ⌘L focus the composer. ⌘P find a file (Files' filter), ⌘F find in the open file.
- ⌘K the command palette, listing every action of the Workspace and View menus with its keys; picking one runs it like the menu does. Quit stays in the menu bar.

Inside a terminal, keys go to the program except ⌘ shortcuts.

### Look

Pulpo Dark, from Pulpo's `theme.rs`:

| Role | Color |
|---|---|
| background | `#090909` |
| panels | `#101012` |
| code (the Changes diff, the Files editor) | `#17181B` |
| borders | `#232429` |
| accent | `#5E6AD2` |
| text | `#E3E4E7` |
| muted | `#97979A` |
| dim | `#595A5C` |
| hover | `#1E2025` |

- The ANSI palette is the same as Pulpo's. Added and removed lines carry the success (`#4CB782`) or danger
  (`#EB5757`) color at 20% over the code surface, with a 3px bar of the full color at their left edge.
- Code is colored by one syntax palette, set in `theme.rs` over the kit's highlight theme: keywords `#7AA2F7`,
  fields and `self` `#F7768E`, numbers and constants `#FF9E64`, strings `#9ECE6A`, types `#E5C07B`, functions
  `#C3A6FF`, operators and escapes `#89DDFF`, comments `#6E7280`. Claude Code desktop's diff is the reference
  for how readable code should be.
- Built as a gpui-kit theme.
- Modern UI elements: rounded panes, quiet borders, compact cards, the system font for UI, a monospace for code
  and terminals.
- One UI text size: 13px in the system font everywhere (titles, rows, project names, tabs, buttons, dialogs,
  hints); hierarchy comes from color (text, muted, dim), dialog titles only add weight. Monospace only for
  code-like content (terminals, the live log, Changes, Files, chat code and tool output), at the same 13px.
- One icon size: 16px for every icon. Sidebar rows are 28px with 6px corners; the selected row takes the hover
  color, not the accent. Borders are 1px and quiet. Dialogs open centered, without animation and without dimming
  the window behind them.
- Claude Desktop is the reference for spacing and density. The visual-polish step compares screenshots side by
  side.

### Persistence (all in the state folder)

- **Registry of workspaces**: Pulpo's format and `flock`.
- **Layout**: the workspace on screen, the divider, the panel's state, the folded projects.
- **Per chat**: the transcript, agent, ACP session id.
- **PR watcher**: items already delivered.
- **Logs**: setup and teardown logs, the server log.

## Left to the builder

- Crate layout inside the Cargo workspace, and the server protocol's encoding.
- How the Changes view is built (gpui-kit's `Diff` if it supports inline comment rows; otherwise a custom
  virtualized list).
- Polling cadence and back-off, notification grouping.
- How a reboot is detected and terminals reopened (Pulpo's approach is the reference).
- Packaging: a `make install` that builds `Pulpo.app` into `/Applications` with ad hoc signing; notarized
  releases later.
- The order of work. A suggested slicing, each slice usable on its own:
  1. app shell and server with workspaces (create, list, delete);
  2. terminals;
  3. chats over ACP;
  4. Changes with comments;
  5. Files;
  6. PR watcher and notifications;
  7. keys, palette, visual polish.

  Ideas for after these are in the [backlog](../backlog.md).
