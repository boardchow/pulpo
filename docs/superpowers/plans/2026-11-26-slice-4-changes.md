# Slice 4: Changes with comments Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The panel's Changes tab shows what the workspace's branch changed as one scroll of syntax-highlighted unified diffs, lets the owner comment on a line or a range, keeps those comments on their code as the agent edits, and puts them all in the composer with "Send N comments".

**Architecture:** `pulpo_server::changes` reads the patch with git (pure functions, ported from Pulpo's `review.rs`) and owns the `Comment` type, the following of comments and the message. The app polls that patch for the shown workspace on a background thread, like the branch chip, and shows it with gpui-kit's `Diff` (one `DiffState` per view, comments as `DiffAnnotation`s). Comments live in the server, per workspace, so every window sees them and they outlive an app restart and a server upgrade; the app sends the whole list on each change.

**Tech Stack:** Rust 2024, gpui-kit 0.11 (`component::diff::{Diff, DiffState, DiffFile, DiffAnnotation, DiffLinePosition, DiffLineRange, DiffSide, DiffEvent}`, `component::tree`, `input::TextareaState`), git.

**Spec:** `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`: Changes tab, The screen (right panel, tab counter), Look (Changes at 12px monospace, one 13px UI size, 16px icons), Architecture (`changes` in the server).

## Global Constraints

- Never depend on gpui directly: `use gpui_kit::*`, components via `gpui_kit::component`. No new crates.
- One UI text size, `theme::text()` (13px); one icon size, `theme::icon_size()` (16px); the diff in monospace at 12px. Pulpo Dark colors from `theme.rs`; added and removed backgrounds as in `theme.rs`. No animations, no dimming overlays.
- Pulpo's words: project, workspace, terminal, files, changes. Never the em dash, in code, UI text, docs or commits.
- The base is Pulpo's `review::base`: the merge-base of HEAD with origin's default branch (`origin/HEAD`, else `origin/main`, `origin/master`, `main`, `master`); on that branch itself, HEAD. Untracked files count as added.
- Comments are drafts kept per workspace while the server runs (across app restarts and upgrades, not across a server restart).
- "Send N comments" puts one message in the composer and never sends it; the owner presses Enter.
- The server protocol stays backward compatible with the previous build: new `Resume` fields are `#[serde(default)]`; `PROTOCOL` becomes 4.
- Every control that has a shortcut shows it in its tooltip.
- AGENTS.md rules: smallest complete change, zero comments by default, `shortcut:` notes for known limits, `make test` passes.

## Review Focus

1. A workspace on its default branch with nothing changed, or a folder workspace whose repository has no `origin`: the tab reads "Changes" with no count and the view says "No changes"; no error. (Task 1 `the_default_branch_shows_only_uncommitted_changes`, `a_repo_without_origin_diffs_against_main`.)
2. A binary file, a huge generated file (a lockfile over 1 MB of patch) or a file with invalid UTF-8: its header shows with its counts and no rows, the rest of the changes still show, nothing freezes. (Task 1 `a_huge_file_keeps_only_its_header`, `binary_and_invalid_utf8_files_still_parse`.)
3. The agent rewrites the lines a comment sits on, or moves them: the comment follows the code when it appears exactly once, else it is marked outdated and still sent with its quoted lines. (Task 1 `a_comment_follows_its_moved_lines`, `a_comment_whose_lines_changed_is_outdated`.)
4. The owner is writing a comment while a refresh lands: the text being written survives, and the view does not jump away from the line being commented. (Task 4 `a_refresh_keeps_the_comment_being_written`.)
5. A workspace is deleted, or a second window is open: comments go with the workspace, and the other window shows the same comments at once. (Task 2 `comments_reach_every_app_and_go_with_their_workspace`.)

---

## File structure

| File | Responsibility |
|---|---|
| `crates/pulpo-server/src/changes.rs` (new) | base, patch, `Comment`, following, the message |
| `crates/pulpo-server/src/proto.rs` | `Comments` both ways, `PROTOCOL = 4` |
| `crates/pulpo-server/src/server.rs` | the comment store: send, broadcast, drop on delete, carry through upgrade |
| `crates/pulpo-desktop/src/model.rs` | `comments: HashMap<u64, Vec<Comment>>` |
| `crates/pulpo-desktop/src/changes_view.rs` (new) | poll, `DiffState`, comment rows, Send N comments, file tree |
| `crates/pulpo-desktop/src/shell.rs` | the Changes tab body, its counter, the tree toggle |
| `crates/pulpo-desktop/src/composer.rs` | `append` made public for the comments message |

## Shared types (Task 1, used everywhere)

```rust
// pulpo_server::changes
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Comment {
    pub id: u64,
    /// Relative to the workspace folder, as the patch names it.
    pub path: String,
    /// On the old side: the lines were deleted.
    pub deleted: bool,
    /// One-based, inclusive.
    pub first: usize,
    pub last: usize,
    pub text: String,
    /// What the lines said, to follow them.
    pub code: Vec<String>,
    pub outdated: bool,
}
```

New `ToServer::Comments { workspace: u64, list: Vec<Comment> }` (replaces the workspace's list) and `ToClient::Comments { workspace: u64, list: Vec<Comment> }`.

---

### Task 1: The patch, comments and the message (server crate)

**Files:**
- Create: `crates/pulpo-server/src/changes.rs`
- Modify: `crates/pulpo-server/src/lib.rs`

**Interfaces:**
- Produces: `Comment` (above); `pub fn base(root: &Path) -> String` (port Pulpo's `review::base`, `crates`-local `git` helper with `--no-optional-locks`); `pub fn patch(root: &Path) -> String`; `pub fn follow(comments: &mut [Comment], patch: &str) -> bool` (true when any comment moved or changed its `outdated`); `pub fn message(comments: &[Comment]) -> String`; `pub const MAX_FILE_PATCH: usize = 1 << 20`.

`patch` is `git diff --no-color --no-ext-diff --no-renames --unified=1000000 <base>` (whole files, so every fold can expand), then each untracked file (`git ls-files --others --exclude-standard -z`) as `git diff --no-index --no-color --unified=1000000 -- /dev/null <path>` (exit code 1 means "different", not an error). A file section (from one `diff --git` line to the next) longer than `MAX_FILE_PATCH` keeps only its header lines, before the first `@@`. Git runs with the scripts `PATH` like `git.rs`.

`follow` ports Pulpo's `follow_code`: per comment, read its side of its file from the patch (the new side is `' '` and `'+'` lines, the old side `' '` and `'-'` lines, numbered from the hunk header); keep it where it is when the lines at `first` still equal `code`, else move it to the only place they appear, else mark it outdated. A file gone from the patch makes its comments outdated.

`message` sorts by (path, first), and writes each as below, joined by a blank line, with control characters other than `\n` and `\t` removed:

```
src/app.rs:12-14
> first quoted line
> last quoted line
The comment's text, trimmed.
```

A single line is `src/app.rs:12`; deleted lines add ` (deleted)`; an outdated comment adds ` (outdated)` after the place.

- [ ] **Step 1: Write the failing tests** in `changes.rs`, each in a scratch repo (`crate::scratch`, `git init`, commits with `-c user.email=t@t -c user.name=t`):
  - `the_default_branch_shows_only_uncommitted_changes`: on `main` with a clone-like `origin/main` ref (`git update-ref refs/remotes/origin/main HEAD`), a committed file is not in `patch`, an edited tracked file and a new untracked file are; `base` is `"HEAD"`.
  - `a_branch_diffs_against_its_merge_base`: a branch with one commit off `origin/main`, after `origin/main` moved on with another file: `patch` has the branch's file only.
  - `a_repo_without_origin_diffs_against_main`: no remote, branch off `main`: `patch` has the branch's commit.
  - `a_huge_file_keeps_only_its_header`: an untracked file of `MAX_FILE_PATCH + 1` bytes of text and a small edited file: the big file's section has no `@@`, the small one is whole, and `gpui`-free parsing is left to Task 3.
  - `binary_and_invalid_utf8_files_still_parse`: a new file with a NUL byte and one with `\xff`: `patch` names both, no panic.
  - `a_comment_follows_its_moved_lines`: a patch where two lines moved down by three: `follow` returns true and `first`/`last` moved by three, `outdated` false.
  - `a_comment_whose_lines_changed_is_outdated`: the lines changed text, or appear twice: `outdated` true, lines kept.
  - `the_message_quotes_each_comment_in_file_order`: two comments in `b.rs` and `a.rs`, one deleted, one outdated, one with a `\x1b` in its text: exact expected string.
- [ ] **Step 2:** `cargo test -p pulpo-server changes` fails to compile.
- [ ] **Step 3:** Implement as described.
- [ ] **Step 4:** The tests pass.
- [ ] **Step 5:** Commit "Read a workspace's changes and follow comments on them".

### Task 2: The server keeps each workspace's comments

**Files:**
- Modify: `crates/pulpo-server/src/proto.rs`, `crates/pulpo-server/src/server.rs`
- Test: `crates/pulpo-desktop/tests/server.rs`

**Interfaces:**
- Consumes: `changes::Comment`.
- Produces: `ToServer::Comments`, `ToClient::Comments` (above), `PROTOCOL = 4`. After `Hello`, the server sends one `ToClient::Comments` per workspace that has any. A `ToServer::Comments` for a listed workspace replaces its list (an empty list removes it) and goes to every client, the sender included; for an unknown workspace it is ignored. A deleted workspace's comments are dropped. `Resume` gains `#[serde(default)] comments: Vec<(u64, Vec<Comment>)>`, written by `hand_over` and read by `resume`.

- [ ] **Step 1: Write the failing tests** in `tests/server.rs`, with the existing helpers:
  - `comments_reach_every_app_and_go_with_their_workspace`: two connections, a folder workspace; the first sends `Comments` with one comment; both receive `ToClient::Comments` with it; a third connection gets it right after `Hello`; deleting the workspace, then a fourth connection gets no `Comments`.
  - `comments_survive_an_upgrade`: comments set, then the upgrade flow of `an_upgrade_keeps_the_server_and_a_running_setup`; a new connection after it gets them.
- [ ] **Step 2:** The tests fail (unknown variant).
- [ ] **Step 3:** Implement: `comments: HashMap<u64, Vec<Comment>>` on `Server`; send after `Agents` on `Hello`; drop on a successful `Delete` and in `settle` for forgotten workspaces.
- [ ] **Step 4:** `cargo test -p pulpo-desktop --test server comments` passes, and `cargo test -p pulpo-server proto` still passes.
- [ ] **Step 5:** Commit "Keep comments per workspace in the server".

### Task 3: The Changes tab shows the diff

**Files:**
- Create: `crates/pulpo-desktop/src/changes_view.rs`
- Modify: `crates/pulpo-desktop/src/main.rs` (mod), `crates/pulpo-desktop/src/shell.rs`, `crates/pulpo-desktop/src/model.rs`

**Interfaces:**
- Consumes: `changes::patch`, `Model::current()`.
- Produces: `pub struct ChangesView` with `pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self`, `pub fn files(&self) -> usize` (the tab counter), `pub fn scroll_to(&mut self, path: &str, cx: &mut Context<Self>)`. `Model` gains `pub comments: HashMap<u64, Vec<Comment>>`, set from `ToClient::Comments` and pruned to listed workspaces on `ToClient::Workspaces`; it emits `Change` like other updates so views redraw.

The view keeps `patch: String` and `state: Entity<DiffState>` (`DiffState::new(files, cx)` with defaults: unified, 3 lines of context, 20-line expansion). It polls the current workspace's `root` every `CHANGES_POLL = 2 s` with `cx.background_spawn(changes::patch)`, restarting when the workspace changes, like `Shell::watch_branch`. When the patch differs from the last, it parses with `DiffFile::parse_with(&patch, DiffParseOptions::new().truncated_hunks(true))` (on a parse error: keep the old files and show the error in place of the diff) and calls `set_files`. Since `set_files` resets the viewport, it then calls `scroll_to_line` on the last line hovered (`on_line_hover`), if it is still there: `// shortcut: a refresh keeps the hovered line in view, not the exact scroll; fix when DiffState exposes its scroll offset.` Rendered with `Diff::new(&state)` in monospace at 12px, `DiffHoverHighlight::Line`, `DiffHunkSeparator::LineInfo`, `DiffChangeIndicator::Bars`, change backgrounds from `theme.rs`. No changes: centered muted "No changes". No workspace: nothing.

`shell.rs`: tab 0 renders the view instead of "Arrives in slice 4"; its label is "Changes" followed by the count when above zero, in the muted color.

- [ ] **Step 1: Write the failing tests** in `changes_view.rs` (`TestAppContext`, a scratch repo with one edited file and one untracked file, a `Model` with that folder as the current workspace):
  - `shows_the_changed_files_and_counts_them`: after the first poll, `files() == 2` and the state's paths are both files.
  - `an_unchanged_patch_keeps_the_view_as_it_is`: a second poll with no edit does not call `set_files` (a collapsed file stays collapsed and the selection stays).
  - `a_workspace_switch_shows_the_other_changes`: switching `current` to a clean folder gives `files() == 0`.
- [ ] **Step 2:** They fail to compile.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** The tests pass; `cargo run -p pulpo-desktop` in the render harness shows a highlighted diff (screenshot kept for Task 6).
- [ ] **Step 5:** Commit "Show the workspace's changes in the Changes tab".

### Task 4: Comments on lines

**Files:**
- Modify: `crates/pulpo-desktop/src/changes_view.rs`

**Interfaces:**
- Consumes: `changes::{Comment, follow}`, `Model::comments`, `ToServer::Comments`.
- Produces: `pub fn comments(&self, cx: &App) -> &[Comment]` for the current workspace (Task 5).

Opening a comment: `on_add_annotation` (the add button beside the hovered line and at the end of a drag selection) and `on_line_click` both open one draft under the range's last line, replacing any draft already open. The draft is a `TextareaState` (`submit_on_enter(true)`, `auto_grow(1, 8)`), focused; Enter saves, Shift+Enter is a new line, Esc or an empty save cancels. Saving makes a `Comment` with `code` taken from the range's lines (`DiffState::selected_text` after `set_selected_lines`, split on `\n`), id one above the workspace's highest, and sends the whole list.

Showing comments: each comment not outdated is a `DiffAnnotation::line` under `(path, side, last)`; an outdated one is a `DiffAnnotation::file` on its path (or at the top when its file is gone), with its quoted `code` and a muted "Outdated". A comment row shows its text and, on hover, Edit (reopens it as the draft) and Delete (removes it and sends the list). Lines a comment covers get a `DiffDecoration` in the accent at low alpha.

Following: after each new patch, `follow` the current workspace's comments; if it returns true, send the list.

- [ ] **Step 1: Write the failing tests:**
  - `saving_a_draft_sends_the_comment_with_its_code`: open a draft on lines 2-3 of the edited file, type "Rename this", press Enter: the model's link receives `Comments` with one comment `{ path, deleted: false, first: 2, last: 3, code: [line 2, line 3], text: "Rename this" }` (use the test link pattern from `composer.rs` tests, or a recording `Link`).
  - `an_empty_draft_or_esc_sends_nothing`.
  - `a_refresh_keeps_the_comment_being_written`: with a draft open and text typed, edit the file and poll: the draft is still open with its text.
  - `moved_lines_take_their_comment_along`: a stored comment on lines 2-3, then two lines inserted above them in the file: after the poll, `Comments` is sent with lines 4-5.
- [ ] **Step 2:** They fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** They pass.
- [ ] **Step 5:** Commit "Comment on lines in the Changes tab".

### Task 5: Send N comments

**Files:**
- Modify: `crates/pulpo-desktop/src/changes_view.rs`, `crates/pulpo-desktop/src/composer.rs`, `crates/pulpo-desktop/src/shell.rs`

**Interfaces:**
- Consumes: `changes::message`, `ChangesView::comments`.
- Produces: `Composer::append(&mut self, workspace: u64, text: &str, files: &[PathBuf], images: &[transcript::Image], window, cx)` (today's private `unqueued`, renamed and made public; `Unqueued` calls it); `pub enum ChangesEvent { Send(u64, String) }` emitted by `ChangesView`.

A bar at the bottom of the Changes view while the current workspace has comments: the count ("1 comment", "N comments") muted on the left, a primary "Send N comments" button on the right. Pressing it emits `ChangesEvent::Send(workspace, message(&comments))` and sends an empty list for the workspace. `Shell` subscribes and calls `composer.append(...)`, which puts the text at the end of the draft and focuses the composer. Like Claude Desktop, the comments leave the Changes view once they are in the composer.

- [ ] **Step 1: Write the failing tests:**
  - `send_puts_the_comments_in_the_composer_and_clears_them` (in `shell.rs` tests or `changes_view.rs`): two stored comments, press the button: the composer's text equals `message(...)`, `Comments` with an empty list is sent, the bar is gone, nothing was sent as a `Prompt`.
  - `appending_to_a_draft_keeps_what_was_typed`: composer text "Also:" then append: "Also:\n\n" + message (whatever `appended` already does, asserted as is).
- [ ] **Step 2:** They fail.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** They pass.
- [ ] **Step 5:** Commit "Send the comments to the composer".

### Task 6: File tree, look and spec

**Files:**
- Modify: `crates/pulpo-desktop/src/changes_view.rs`, `crates/pulpo-desktop/src/shell.rs`, `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`, `docs/superpowers/plans/2026-11-25-slice-1-followups.md`

**Interfaces:**
- Consumes: `ChangesView::scroll_to`.

A list-tree toggle (`LucideIcon::ListTree`, 16px, tooltip "Show changed files") at the right of the tab strip, shown on the Changes tab only, hidden by default and remembered in the layout like the panel's state. When on, a gpui-kit `tree` of the changed paths (folders folded into one row when they hold a single folder, as Pulpo's `tree::of_paths`), each file with its `+N −M` in the added and removed colors, sits at the left of the diff (220px, a 1px border); clicking a file calls `scroll_to`.

- [ ] **Step 1: Write the failing test** `tree_rows_fold_single_child_folders`: paths `src/a/b.rs`, `src/a/c.rs`, `README.md` give rows `src/a` (folder) with `b.rs`, `c.rs`, then `README.md`.
- [ ] **Step 2:** It fails.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** It passes.
- [ ] **Step 5: Look.** With the render harness (sandboxed HOME and XDG, abort on build failure), screenshot the Changes tab with comments, a draft, an outdated comment, the tree and the Send bar, next to Claude Desktop's Changes view. Fix spacing and colors until every icon reads as the same size and all text is 13px except the 12px diff.
- [ ] **Step 6:** Write what the build decided back into the spec's Changes tab section (the poll instead of file watching, comments in the server, the scroll shortcut) and add this slice's deferred items to the follow-ups doc.
- [ ] **Step 7:** `make test` passes. Commit "Add the changed files tree and record the Changes decisions".
