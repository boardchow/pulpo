# Backlog: ideas and follow-ups

Everything noted and not built yet, in one place. An idea gets its own spec or plan before it is built. A follow-up is fixed when the code it touches is next changed.

## Ideas

- **Linear issues in Pulpo.** The MVP left it out (tickets are pasted, agents use their own Linear tools); it was the first integration the owner wanted after the slices.
- **Side chats** outside any workspace, to ask quick unrelated questions.
- **Codex and Gemini agents.** Their entries are already in `agents.toml`, commented out; neither has been tried in Pulpo.
- **Notarized releases.** `make install` signs ad hoc today.

## Performance

From the [performance plan](plans/2026-11-28-performance.md), whose tracks A to G are done.

- **Streaming a long message** (Task E5, measured in the plan):
  - B: resume the vendored kit's code block highlighter where it stopped, instead of highlighting the whole block on each chunk. Helps only while a code block streams (late chunks of a 300 line block cost about 41 ms).
  - C: make gpui-base's `text_line_bounds` linear in rows. Helps every paint of a long paragraph in the chat, including each indicator tick while an agent works (up to 152 ms per chunk for one long paragraph). Needs a fourth vendored crate or an upstream fix: the owner decides.
- **After the performance work, the owner's steps:** run `make install`, edit `~/.config/pulpo-desktop/agents.toml` so the Claude adapter runs without npx (F1), stop leftover sandbox servers, then measure again after a working day and put the numbers beside the plan's baseline.
- **Needs its own design first:**
  - A file system watcher in place of the Changes, Files and branch polls (`notify` 8.2 is already in `Cargo.lock`). Open: paths to ignore, debouncing an agent writing many files, network or very large trees.
  - Indicators as GPUI scene animations, so a tick costs no layout or paint. Blocked by the forced reduced motion (`theme.rs:102`), which gpui-pre honors in `elements/svg.rs`.
  - The message list as its own cached view. Helps only while waiting or thinking, since a running tool row has its own spinner.
  - Three frame buffers instead of five (46 MB less at full screen) through the older CVDisplayLink path (`vendor/gpui-pre-macos/src/window.rs:1161`). The price is a wake on every refresh while visible: needs the owner's eyes on scrolling, typing and resizing, and the idle CPU.
  - A smaller diff context than `--unified=1000000` (`changes.rs:64`), which changes how expanding context works.
- **Seen while reading, not measured:** the commit list has no cap (`changes.rs:55`), search hits are not virtualized (`files_view.rs:904`), the `?` search reads files one after the other (`files.rs:148`), and typing in the Files editor compares the whole text with the saved copy on each key (`files_view.rs:233`). Promote one to a task if it shows up in use.

## Follow-ups

Findings from the slice reviews that were judged safe to defer.

### Slice 1 (shell, server, workspaces)

Names below predate the rename to pulpo-desktop.

- Parked minor (T3, for final review): setup_script prints config_path even when Pulpo's fallback file was read (worktree.rs:736); untested: refusal of a non-worktree folder inside workspaces/, no-free-ports path; unsaved() git calls lack setsid/GIT_TERMINAL_PROMPT (local, read-only).
- Task 4: minor (deferred): Docker test final assertion can pass on error text (assert ok from last poll); no fsync before rename; volume-emptying needs sh in db image; undo branch-moved / made_branch=false paths untested.
- Task 4: minor (deferred): zero-byte registry errors (safe); label check trusts a fixed-name volume first created by the workspace project.
- Task 5: minor (deferred): client unit test loop unbounded (client.rs:359-367); integration waits unbounded (tests/server.rs:214,238); unknown command / forget-workspace without root exits 0 (main.rs:79); idle-exit window between socket removal and exit (Pulpo parity); slow-client drop, Event::Gone, recorder untested; MAX_FRAME/frame kinds private.
- Task 6: minor (deferred): new isolated workspace shows Ready before setup starts (set_up+fresh_log failure silently dropped); pid-guard test can't catch a broken guard and is timing-dependent; two-client test covers only create/rename; projects::register unlocked RMW from two threads; workspace whose repo folder was deleted can never be deleted (current_dir(repo)); removal finishing before set_phase(Removing) gives spurious Error; git runs synchronously on the event loop; panicking creation thread blocks idle exit.
- Task 6: minor (deferred): final SIGKILL to -pid after leader reaped (pid reuse, negligible); stop-thread panic blocks idle exit; removal failing to start after a stop leaves SettingUp with dead pid until next settle.
- Task 7: minor (deferred): failed exec after passing check may leave SIGPIPE at default (restore SIG_IGN); stop() may waitpid an already-reaped pid (pid reuse window); only spawn-failure upgrade path tested; Conn::hung_up also returns on timeout; test hard-codes protocol 1; second Upgrade overwrites first silently; read_resume accepts version 0.
- Task 8: minor (deferred): connect failure eprintln every second forever (no backoff); apply(Gone)/apply(Error)/sidebar::render untested; stale list while disconnected; button hover/active colors off-palette (#6E79DA, #5560C2).
- Task 9: minor (deferred): dialog error stays until next submit; add_discovered untested; empty HOME edge; sidebar button wiring untested; Vec+retain dedup slightly clever.
- Task 10: minor (deferred): open child not reaped and spawn error discarded (actions.rs:41-43); log read on UI thread, non-UTF-8 shows 'isn't there', long lines clipped; double Delete click opens two dialogs; rename sends unchanged label, empty label closes silently; test gaps (nothing-sent-before-click, kept-branch line, menu order, path with spaces); temp dirs not cleaned.
- Task 11: minor (deferred): layout save errors dropped silently; layout read twice at startup; step with stale/no current goes to first even for Previous; keys::bind and divider restore untested.
- Task 12: minor (deferred): VERSION grep breaks if crate moves to version.workspace; blocked_by_other_build and toast branch untested.
- Task 12: minor (deferred): failed second mv leaves no Pulpo.app (old at .old); failing final rm -rf exits non-zero after a good install.
- Final fix-wave re-review (deferred): scripts may get a different XDG_* than the server (self-heals); a moved repository keeps a locked worktree record, so re-creating the same name fails at git worktree add (unlock/prune our own missing path first); commit-failure undo path in add_isolated untested; stale `pending` selection after a refused Create; resume() recaptures the login environment (up to 10 s) instead of carrying it in Resume; hand-deleted log makes a live orphan look ended.
- Formatting: cargo fmt --check reports many diffs and there is no rustfmt.toml; add one matching the style or format once.
- PROTOCOL was not bumped for the Creating phase (fine while unreleased).

### Slice 2 (terminals)

- Option is Meta unconditionally, so layouts that type | [ ] { } with Option lose them; make Left Option configurable later.
- Split sizes are not saved across restarts.
- After ⌘W, focus goes to the Shell instead of the neighbouring terminal.
- Scrollback older than the 4 MB output buffer is lost across an upgrade.
- Keystrokes queued and query replies pending at the moment of an upgrade are lost.
- The reader thread of a removed terminal can outlive it while a background job holds the slave.
- The terminal list is rewritten to `terminals.json` on every resize; stale entries linger when nothing reopens; an unreadable file is silent.
- Shift+F1 to F4 are sent unmodified; UTF-8 mouse reports above column 2047 are not handled.
- Ligature fonts are not drawn as ligatures.
- ZWJ sequences, variation selectors and combining marks have little render coverage.
- `pressed` can stick if a mouse-up is never delivered; Up is skipped if Shift is pressed mid drag in a reported drag.
- IME was not tried with a real input source.
- Cmd-C with a selection scrolled out of view; empty key_char input; spawn size is taken from an arbitrary view.
- Server: TermSize comes from alacritty's test module; DimWhite range is 259..=265 instead of 259..=266; inverse default ignores OSC 10/11; the screen is walked twice per frame.
- Server: the pty Drop reaps once with WNOHANG; a buffer file may remain if a resume crashes; the rows==1 nudge does nothing.
- Tests missing for: the Full-damage fallback, a wide char in a selection, the agent double Ctrl-C in stopping.rs, output produced during an upgrade handover, the failed-exec CLOEXEC restore, input time and Seen end to end, the nested server beyond its socket location.
- Final fix-wave re-review (deferred): the port probe's raw socket lacks close-on-exec, so a shell spawned during a probe could keep the port bound (set FD_CLOEXEC right after `socket`); input dropped over the 8 MB budget sends one Error per 64 KB chunk and can leave holes in a huge paste (send one Error per burst, drop the rest of that paste); an Upgrade to a missing exe is refused as "already running this build or newer"; an older-protocol server with a newer mtime (switching dev branches) leaves the app on an error toast without a restart hint.

### Slice 3 (chats)

- Chats: permission ids restart at 1 after an upgrade (the fold takes the latest); a NewSession whose agent is still starting at upgrade time is lost; while an upgrade waits after `hold()`, a stopped slot is missing from the list and prompts to it are dropped; a Starting chat with a queued prompt that hangs at initialize holds the upgrade (Cancel doesn't clear the server queue).
- Chats: Stop during start relies on the race added in Task 7; `choose()` can clear a folder a racing sync just started for an isolated workspace; `settle` forgets workspaces without removing their chat folders; a chat folder is removed before the registry save.
- Chats: the whole transcript goes out in one frame (many pasted images could pass the 64 MB frame cap); `push_chats` clones the chat list every loop turn; clippy large_enum_variant on ToClient and Event::Chat.
- Chat view: the Starting state hides once there is history; file chips show the full path; tool titles with backticks render raw; no tests for the Failed bar and the sidebar dot mapping; the Markdown of a reply is cloned per streamed chunk.
- Command blocks: Run appends to a half-typed prompt line; a fresh terminal gets a multi-line command before its shell turns on bracketed paste; `last_terminal` is written during render; the Run and Copy buttons sit at the block's top right rather than centered for one-line blocks.
- Composer: the list stays visible after a cursor move until the next key; Esc with a zero-match list needs two presses; drafts of deleted workspaces stay in memory; Esc inside an open picker may reach Stop; Enter before the `@` walk finishes sends the raw text.
- Real agent check: `cargo test -p pulpo-desktop --test real_claude -- --ignored --nocapture` runs Claude in a throwaway repo with an isolated state (uses your Claude login).
- Final fix-wave re-review (deferred): "N earlier messages not shown" counts transcript entries (each streamed chunk is one), so it overstates; the draft prune runs only when the composer renders; a chat both read-only and Failed shows two "new session" buttons sharing an id; a nested server can idle-exit while its agents run without stopping them; one live entry (a huge tool output, or one prompt with several 5 MB images) can still pass the 32 MB client backlog; `Chats::shown` is never pruned on a nested server; an existing 0755 `chats/` folder keeps its mode.
- Chat queue follow-up review (deferred): restoring an edited prompt into the shown draft clears its undo history; an undecodable image in an edited prompt is dropped silently; queued text goes out in every chat-list broadcast (cap to a preview if large pastes show); an attachment-only queued prompt has only a caption to hover; queue ids restart at 1 after a server restart; an edited prompt's leading /command comes back as plain text; a long queue has no scroll limit; a server crash loses queued prompts (in memory).

### Slice 4 (Changes)

- Changes: `patch()` turns a git failure into an empty patch, so every comment reads outdated until the next good poll; outdated comments are invisible when no changes are left.
- Changes: the `--no-index` call lacks `--no-ext-diff`; the `ls-files` output is trimmed, so a trailing space in the last name is lost; a huge untracked file is read whole before the cap.
- Changes: names git still quotes (`"`, `\`, control characters) and non-UTF-8 paths have no sides, so their comments read outdated.
- Changes: comments arriving while the workspace registry is unreadable are dropped silently; no test for comments of an unknown workspace.
- Changes: a stale list sent by the follow between a save and its echo can drop the saved comment; Enter pressed twice before the echo sends the comments twice.
- Changes: a workspace switch shows "No changes" briefly; the connectivity guard keys on the link only.
- Changes tests missing for: the follow skip, the echo not triggering another send, a subfolder untracked file; the collapsed-file assertion in the unchanged-patch test proves nothing; the binary and UTF-8 test discards the follow result.
- gpui-kit: ask upstream for a diff marker lane before the line numbers that stays without markers, then drop `vendor/gpui-component` and the `[patch.crates-io]` entry.
- Changes: the tree can mark the wrong file after a jump into the middle of a long file with no header on screen (scrollbar track click, a refresh anchor, next change) until the next header shows.

### Slice 5 (Files)

- Files: a ⌘S racing the 2 s poll can raise a false "Changed on disk" bar (carry the snapshot's stamp into `follow`); Reload clears `modified` before the reread lands, so a failed reread leaves edits unflagged; a rename or create racing the poll can briefly close or mark the open file, and a ⌘S during a rename writes the old path.
- Files: Save in the unsaved-edits dialog writes the shown workspace's file if the workspace switched under the dialog; a second read can stack a second unsaved dialog; Quit from inside another dialog stacks the Quit dialog on top of it.
- Files: `files::rename` checks then renames (a race); `trash` with a path starting with `-`; names are not trimmed; a hard-link rename succeeds as a no-op.
- Files: the view is created and polls even if the tab is never opened; a folder that fails to list collapses without an error row; hit rows have no hover; the poll's folder set is built in one dense line.
- Files tests missing for: keystroke routing of ⌘S and ⌘F (only dispatched actions are tested), ⌘S while a note covers the open file, the "No matches" note, dimming inherited inside an ignored folder, a folder dropped with its workspace, a stale grep discarded, Save with a failed write, delete of a modified open file, the trash failure dialog, the Quit dialog's Quit button, the hidden-panel focus hand-back; list tests depend on `git` and the global excludes file.
- Shell: the `TABS` third field is now used by Terminal only.

### Slice 6 (notifications and the PR watcher)

- Notifications: not dismissed when the owner answers or reads the chat; no test that one fires again after 10 s; never checked in the real bundle by the build (the session could not record the screen).
- PR watcher: one page of each list (100 checks, 100 threads of 50 comments, the last 50 reviews and 100 comments); the log tail is only for GitHub Actions; a failing check's log is fetched once on the baseline poll; the branch of a merged PR is rechecked at the slow cadence, so a branch switch can wait up to 2 minutes.
- PR watcher: a nested server polls gh for every Ready workspace too (twice the API use while developing) and keeps a deleted workspace's record until it starts again; every server test with a Ready workspace runs the real `gh` once (it fails without a GitHub remote and backs off).
- PR watcher: `pulls.json` grows with every delivered id until the workspace is deleted; the registry is read every 250 ms by the schedule.
- PR UI: no screenshot check of the badge and title bar chip yet (icon sizes, the badge beside the status dot).
