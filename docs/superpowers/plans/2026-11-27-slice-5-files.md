# Slice 5: Files Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The panel's Files tab shows the workspace's whole folder as a lazily loaded tree (gitignored entries dimmed) with one "Filter, or ? to search" field, opens a file in gpui-kit's `Editor` to read or edit it (⌘S saves, ⌘F finds, changes on disk reload or ask), and creates, renames and trashes files from a right-click menu.

**Architecture:** No server work: the files are on the same disk, so the app reads and writes them on background threads, as the Changes poll does. `crate::files` holds the pure, tested file operations (list a folder, list every file, fuzzy filter, grep, read for the editor, create, rename, trash). `crate::files_view::FilesView` is one entity, like `ChangesView`, that follows the shown workspace and keeps a `Folder` per workspace (loaded folders, expanded folders, the open file), so switching workspaces never loses an unsaved edit. A 2 s poll re-lists the loaded folders and checks the open file on disk.

**Tech Stack:** Rust 2024, gpui-kit 0.11 (`component::tree::{tree, TreeItem, TreeState, TreeEvent}`, `component::input::{Editor, EditorState, Input, InputState, InputEvent}`, `component::menu::PopupMenuItem`, dialogs as in `actions.rs`), `ignore` (already a dependency), `nucleo-matcher` 0.3.1 (new, named by the spec, the version Pulpo uses), `/usr/bin/trash` (macOS 15+, the bundle's `LSMinimumSystemVersion`).

**Spec:** `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`: Files tab; Keys (⌘⇧F, ⌘P, ⌘F); Look (Files at 12px monospace, one 13px UI size, 16px icons); The screen (right panel).

## Global Constraints

- Never depend on gpui directly: `use gpui_kit::*`, components via `gpui_kit::component`. The only new crate is `nucleo-matcher = "0.3.1"` (workspace dependency, used by `pulpo-desktop`).
- One UI text size, `theme::text()` (13px), for the field, tree rows, bars and notes; one icon size, `theme::icon_size()` (16px); the editor and search hit text in monospace at 12px. Pulpo Dark colors from `theme.rs`. No animations, no dimming overlays. Buttons and clickable rows show a pointer, inputs and the editor an I-beam.
- Pulpo's words: project, workspace, terminal, files, changes. Never the em dash, in code, UI text, docs or commits.
- The field's placeholder is exactly `Filter, or ? to search`.
- Delete moves to the macOS Trash, never `remove_file`/`remove_dir_all`.
- No write ever replaces something the owner did not name: create refuses an existing name, rename refuses an existing target, save writes only the open file.
- Every control that has a shortcut shows it in its tooltip (`tooltip_with_action`).
- AGENTS.md rules: smallest complete change, zero comments by default, `shortcut:` notes for known limits, `make test` passes.

## Decisions this plan makes (the owner reviews these)

- Layout: the field and the tree sit in a 220 px column on the left of the tab, the open file fills the rest, the same split as Changes with its tree shown. With no file open the right side says "Open a file from the tree".
- The tree shows every file, as any editor does: gitignored ones (`.env`, `target/`) in the dim color, dotfiles too; only `.git` never shows (owner, 2026-11-27). Filtering and searching skip gitignored files, as VS Code does by default, so `node_modules` or `target` don't drown the matches.
- Filtering shows the best 500 matches as a fully expanded tree; Enter opens the best one. Searching needs 2 characters, is literal and smart-case (lowercase ignores case), stops at 500 lines, and skips binary files and files over 1 MB.
- A file over 1 MB, a binary file or one that isn't UTF-8 does not open in the editor; the right side names why.
- The open file is kept per workspace while the app runs, not across restarts. Quitting with unsaved edits asks first.

## Review Focus

1. The agent edits the open file while the owner has unsaved edits: nothing is overwritten either way; a bar offers Reload or Keep, and ⌘S after Keep writes the owner's text. (Task 3 `a_file_changed_on_disk_while_edited_asks`.)
2. The owner switches workspace (or the file's workspace is shown in a second window) with unsaved edits: they are still there on return. (Task 3 `an_unsaved_edit_survives_a_workspace_switch`.)
3. Rename onto an existing name, or a new file named `..`, `a/b`, or an existing name: refused with a message, nothing on disk changes (`fs::rename` replaces silently on Unix). (Task 1 `rename_and_create_refuse_existing_and_bad_names`.)
4. A huge repository (`node_modules` not ignored, 100k+ files) or a huge or binary file: the tree still opens instantly (one folder at a time), the filter caps its walk, the editor refuses the file with a note, nothing freezes the UI thread. (Task 1 `read_refuses_binary_large_and_non_utf8_files`, the `MAX_FILES` cap in `list_files`; Task 2 `a_folder_loads_when_it_opens`.)
5. A file or folder disappears (the agent deletes it, or a branch switch): the tree drops it on the next poll, an open unmodified file closes, an open modified one keeps its text with the bar. (Task 2 `new_and_removed_files_show_on_the_next_poll`; Task 3 `a_deleted_open_file_closes_unless_edited`.)

---

## File structure

| File | Responsibility |
|---|---|
| `Cargo.toml`, `crates/pulpo-desktop/Cargo.toml` | `nucleo-matcher` |
| `crates/pulpo-desktop/src/files.rs` (new) | pure file operations |
| `crates/pulpo-desktop/src/files_view.rs` (new) | the tab: field, tree, filter, search, editor, bars, menu |
| `crates/pulpo-desktop/src/changes_view.rs` | `tree_items` and `tree_order` become `pub(crate)` for the filtered tree |
| `crates/pulpo-desktop/src/keys.rs` | `FindFile` (⌘P), `SaveFile` (⌘S in `Files`), `FindInFile` (⌘F in `Files`), the Quit guard, View menu item |
| `crates/pulpo-desktop/src/shell.rs` | the Files tab body, ⌘P, hidden focus |
| `crates/pulpo-desktop/src/main.rs` | `mod files; mod files_view;` |
| spec | "What the build decided" under Files tab |

## Shared types (Task 1, used by Tasks 2 to 5)

```rust
// crate::files
pub const MAX_FILES: usize = 100_000;
pub const MAX_HITS: usize = 500;
/// Files over this neither open nor get searched.
pub const MAX_OPEN: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry { pub name: String, pub folder: bool, pub ignored: bool }

#[derive(Debug, Clone, PartialEq)]
pub struct Hit { pub path: String, pub line: usize, pub text: String } // path relative to the root, line 0-based

#[derive(Debug, Clone, PartialEq)]
pub enum Unopenable { Binary, TooLarge(u64), Unreadable(String) }
```

Paths inside the view are relative to the workspace root, `/`-separated, `""` for the root itself; they double as tree item ids.

---

### Task 1: File operations

**Files:**
- Create: `crates/pulpo-desktop/src/files.rs`
- Modify: `Cargo.toml` (`nucleo-matcher = "0.3.1"` in `[workspace.dependencies]`), `crates/pulpo-desktop/Cargo.toml` (`nucleo-matcher.workspace = true`), `crates/pulpo-desktop/src/main.rs` (`mod files;`)

**Interfaces:**
- Produces, besides the shared types:
  - `pub fn list_dir(dir: &Path) -> io::Result<Vec<Entry>>`: one level, every entry of `fs::read_dir(dir)` but `.git`; `ignored` is true for the names `ignore::WalkBuilder::new(dir).max_depth(Some(1)).hidden(false)` leaves out (it reads the parents' ignore files too); folders first, then by name. An unreadable `dir` is the error.
  - `pub fn list_files(root: &Path) -> Vec<String>`: every file, same walker without the depth limit, relative and `/`-separated, at most `MAX_FILES` (port of Pulpo's `search::list_files`).
  - `pub fn filter(files: &[String], query: &str) -> Vec<String>`: nucleo `Pattern::parse(query, CaseMatching::Smart, Normalization::Smart)` with `Config::DEFAULT.match_paths()`, best first, at most `MAX_HITS`; an empty query gives nothing.
  - `pub fn grep(root: &Path, files: &[String], query: &str, cancelled: impl Fn() -> bool) -> Option<Vec<Hit>>`: port of Pulpo's `search::grep` (smart case, skip files over `MAX_OPEN` or with a NUL in the first 8000 bytes, trimmed text cut to 200 chars, at most `MAX_HITS`, `None` once `cancelled()`).
  - `pub fn read(path: &Path) -> Result<String, Unopenable>`: `TooLarge(len)` over `MAX_OPEN`, `Binary` with a NUL in the first 8000 bytes or invalid UTF-8, `Unreadable(err.to_string())` on an IO error.
  - `pub fn check_name(name: &str) -> Result<(), &'static str>`: refuses empty, `.`, `..`, and any `/` or NUL, with `"Enter a name"`, `"That name isn't allowed"`, `"A name can't contain /"`.
  - `pub fn create(path: &Path, folder: bool) -> io::Result<()>`: `fs::create_dir` or `File::create_new`, so an existing name is `AlreadyExists`.
  - `pub fn rename(from: &Path, to: &Path) -> io::Result<()>`: `AlreadyExists` when `to` exists (`symlink_metadata`), else `fs::rename`.
  - `pub fn trash(path: &Path) -> io::Result<()>`: runs `/usr/bin/trash <path>`, an error with its stderr when it fails.

- [ ] **Step 1: Write the failing tests** in `files.rs`, each in `crate::layout::scratch(..)`:
  - `list_dir_marks_ignored_entries_and_hides_only_git`: a `git init` folder with `.gitignore` = `target/\nsrc/gen.rs\n.env\n`, files `.env`, `a.rs`, `src/gen.rs`, `src/main.rs`, `target/x`: `list_dir(root)` is exactly `src` (folder), `target` (folder, ignored), `.env` (ignored), `.gitignore`, `a.rs`, no `.git`; `list_dir(root/"src")` is exactly `gen.rs` (ignored), `main.rs` (the root's ignore file applies to a subfolder).
  - `list_files_skips_ignored_files`: files `a.rs`, `src/b.rs`, `src/c/d.rs`, an ignored `target/x` and `.env`: `list_files` sorted is `["a.rs", "src/b.rs", "src/c/d.rs"]` (plus `.gitignore`).
  - `filter_ranks_close_matches_first`: files `["src/files_view.rs", "src/shell.rs", "docs/files.md"]`, `filter(.., "fview")` starts with `"src/files_view.rs"`, `filter(.., "")` is empty, `filter(.., "zzz")` is empty.
  - `grep_is_smart_case_and_skips_binary_files`: `a.txt` = `"Hello world\nnothing\nhello again\n"`, `bin` with a NUL: `"hello"` hits lines `[0, 2]` of `a.txt` only; `"Hello"` hits `[0]`; a `cancelled` that returns true gives `None`.
  - `read_refuses_binary_large_and_non_utf8_files`: text reads back equal; a NUL file is `Binary`; `b"\xff\xfe"` is `Binary`; a file of `MAX_OPEN + 1` bytes is `TooLarge(MAX_OPEN + 1)`; a missing path is `Unreadable(_)`.
  - `rename_and_create_refuse_existing_and_bad_names`: `check_name` on `""`, `"."`, `".."`, `"a/b"` is `Err`, on `"x.rs"` is `Ok`; `create` of an existing file is `AlreadyExists` and leaves its content; `rename(a, b)` with both existing is `AlreadyExists` and both keep their content; a plain `rename` moves; `create(dir, true)` makes a folder.
  - `trash_moves_a_file_out_of_its_folder`: `trash(file)` is `Ok` and the file no longer exists. Mark it `#[ignore]` with the reason "touches the real Trash"; run it once by hand.
- [ ] **Step 2:** `cargo test -p pulpo-desktop files::` fails to compile.
- [ ] **Step 3:** Implement as described.
- [ ] **Step 4:** `cargo test -p pulpo-desktop files::` passes, and `cargo test -p pulpo-desktop files::tests::trash_moves_a_file_out_of_its_folder -- --ignored` passes once.
- [ ] **Step 5:** Commit "Add the file operations the Files tab needs".

### Task 2: The tree, the filter and the search

**Files:**
- Create: `crates/pulpo-desktop/src/files_view.rs`
- Modify: `crates/pulpo-desktop/src/changes_view.rs` (`tree_items`, `tree_order` to `pub(crate)`), `crates/pulpo-desktop/src/main.rs`

**Interfaces:**
- Consumes: Task 1; `changes_view::tree_items(prefix: &str, paths: Vec<&str>) -> Vec<TreeItem>` for the filtered tree.
- Produces:
  - `pub struct FilesView` with `pub fn new(model: Entity<Model>, window: &mut Window, cx: &mut Context<Self>) -> Self`, `impl Render`, `impl Focusable` (the view's own handle), and `pub fn focus_filter(&mut self, window: &mut Window, cx: &mut Context<Self>)` (Task 5's ⌘P).
  - `struct Folder { root: PathBuf, loaded: BTreeMap<String, Vec<Entry>>, expanded: BTreeSet<String>, open: Option<OpenFile> }` kept in `folders: HashMap<u64, Folder>` keyed by workspace id, dropped when the workspace leaves `model.workspaces`. `OpenFile` arrives in Task 3; declare the field there.
  - `const FILES_POLL: Duration = Duration::from_secs(2);`
  - Test ids: the field `files-filter`; tree rows are the tree's own `ListItem`s, found by label; search hits `files-hit-{ix}`.

Behavior:
- On a workspace change (as `ChangesView::watch`), the shown `Folder` is created if missing with `loaded[""]` from `list_dir(root)` on a background thread. Tree items are built from `loaded` and `expanded`: a folder in `expanded` and in `loaded` gets its entries as children; a folder not yet loaded gets one disabled child `Loading…`, a loaded empty one a disabled child `Empty`, so both draw as folders (`TreeItem::is_folder` is "has children").
- Subscribe to the `TreeState`: `TreeEvent::Expanded(id)` adds `id` to `expanded` and loads it if missing; `Collapsed(id)` removes it. A click on a file row opens it (Task 3; in this task, records nothing).
- The poll re-lists every loaded folder on a background thread every `FILES_POLL`; when any listing changed, rebuild the items and keep the selection by id. A folder that fails to list (gone) is dropped from `loaded` and `expanded`.
- The field is an `InputState` with placeholder `Filter, or ? to search`. On `InputEvent::Change`: empty shows the tree; text not starting with `?` walks `list_files` once per non-empty run (kept until the field is emptied) and shows `tree_items("", filter(..))`; text starting with `?` runs `grep` on a background thread with the rest of the text (2+ chars), dropping results whose query is no longer the field's. Esc in the field empties it. Enter opens the first filtered file (Task 3).
- Search results: a scrolling list, a header row per file (the path, 13px) then a row per hit (the line number muted, the text in monospace 12px); a click opens the file at that line (Task 3). No hits shows "No matches"; a grep in flight keeps the old rows.
- Rows look like the Changes tree's (`ChangesView::file_tree`): 16 px Folder or File icon, 13px label, pointer. An ignored entry's icon and label take `theme::quiet()` (Pulpo's dim `#595A5C`), and so does everything inside an ignored folder.

- [ ] **Step 1: Write the failing tests** in `files_view.rs`, with an `open(cx, roots)` helper modeled on `changes_view::tests::open` (recorder link, `FilesView` in a window) and folders built in `layout::scratch`:
  - `the_root_lists_folders_first`: root with `src/main.rs`, `b.txt`, `a.txt`: the tree's top labels are `["src", "a.txt", "b.txt"]` and `src` is collapsed.
  - `an_ignored_env_file_shows_and_opens`: a git root with `.gitignore` = `.env\n` and `.env`: the tree lists `.env` (dimmed), and the filter `env` finds nothing (filtering skips ignored files). Task 3 adds: a click on `.env` opens it.
  - `a_folder_loads_when_it_opens`: expanding `src` (via `TreeState` as a click would, or `cx.dispatch` of the tree's expand) shows `main.rs` under it after `run_until_parked`; before that its only child reads `Loading…`.
  - `new_and_removed_files_show_on_the_next_poll`: after the first render, write `c.txt` and remove `a.txt`; advance the clock by `FILES_POLL` (`cx.executor().advance_clock`), the top labels are `["src", "b.txt", "c.txt"]`.
  - `typing_filters_the_tree_and_esc_clears_it`: type `main` into `files-filter`: the tree shows `src` expanded with `main.rs` only; Esc empties the field and the full tree is back.
  - `a_question_mark_searches_inside_files`: `a.txt` = `"needle\n"`, `src/main.rs` = `"x\nneedle\n"`: typing `?needle` shows headers `a.txt`, `src/main.rs` and hits `files-hit-0` (line 1) and `files-hit-1` (line 2); typing `?n` shows nothing (one character).
  - `each_workspace_keeps_its_own_expanded_folders`: two roots; expand `src` in the first, switch `model.current` to the second and back: `src` is still expanded.
- [ ] **Step 2:** `cargo test -p pulpo-desktop files_view` fails.
- [ ] **Step 3:** Implement as described.
- [ ] **Step 4:** The tests pass; `make test` passes.
- [ ] **Step 5:** Commit "List a workspace's files in a tree, filter them and search inside them".

### Task 3: Opening, editing and saving a file

**Files:**
- Modify: `crates/pulpo-desktop/src/files_view.rs`, `crates/pulpo-desktop/src/keys.rs`

**Interfaces:**
- Consumes: Task 1 `read`; Task 2 `Folder`, the row and hit clicks, Enter in the field.
- Produces:
  - `struct OpenFile { path: String, state: Entity<EditorState>, saved: String, stamp: Option<(SystemTime, u64)>, modified: bool, on_disk: Option<OnDisk>, _change: Subscription }` and `enum OnDisk { Changed, Deleted, Failed(SharedString) }` (the bar's reason; `Failed` is a save error).
  - `fn open(&mut self, path: String, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>)`: reads on a background thread; an `Unopenable` shows a note instead of the editor (`Binary file`, `Too large to open (2.3 MB)` with one decimal, the IO message); else an `EditorState::new(window, cx).language(language(&path))` with the text, the cursor at `line` (column 0) and scrolled there. Opening the already open path only moves the cursor.
  - `fn language(path: &str) -> SharedString`: the lowercased extension (`Makefile` gives `make`); the kit maps extensions such as `rs` itself, and an unknown one shows unhighlighted.
  - `pub fn modified_files(&self) -> usize` (Task 5's Quit guard).
  - Actions in `keys.rs`: `SaveFile` bound `cmd-s` and `FindInFile` bound `cmd-f`, both in context `Files` (the view's `key_context`). The kit's own `cmd-f` in the editor wins while the editor has focus; `FindInFile` focuses the editor and calls `open_search(false, cx)`.
  - Test ids: the editor `files-editor`, the bar `files-on-disk` with buttons `files-reload` and `files-keep`, the note `files-note`.

Behavior:
- `modified` is recomputed on each `InputEvent::Change` as `state.value() != saved`; the tree row of a modified open file shows a small accent dot after its label.
- ⌘S writes `state.value()` with `fs::write` (keeps the file's mode and follows symlinks), then `saved`, `stamp` and `modified` update and the bar closes. A failed write sets `OnDisk::Failed(message)` and keeps the text.
- The poll also reads the open file's `(mtime, len)`. Changed and not modified: reload, keeping the cursor line when it still exists. Changed and modified: `OnDisk::Changed`. Missing and not modified: close the file. Missing and modified: `OnDisk::Deleted`. The bar reads "Changed on disk" / "Deleted on disk" / the error, with Reload (Changed only) and Keep; Keep takes the disk's stamp so the bar stays closed until the next change, and the next ⌘S writes the owner's text.
- The editor draws in monospace at 12px with line numbers, soft wrap off, the kit's search on.

- [ ] **Step 1: Write the failing tests** in `files_view.rs`:
  - `a_click_opens_a_file_and_cmd_s_saves_it`: click `a.txt` in the tree, `files-editor` shows `one\n`; type `x` at the start, the row shows the modified dot; dispatch `SaveFile`: the file on disk is `xone\n`, the dot is gone.
  - `an_ignored_env_file_opens_and_saves`: click the dimmed `.env`, type, `SaveFile`: disk has the typed text.
  - `a_search_hit_opens_its_line`: `?needle` then click `files-hit-1`: `src/main.rs` is open with the cursor on line 1 (0-based).
  - `binary_and_large_files_show_why_they_dont_open`: clicking a NUL file shows `files-note` labeled `Binary file`; a `MAX_OPEN + 1` byte file shows `Too large to open (1.0 MB)`.
  - `a_file_changed_on_disk_reloads_when_unedited`: open, write new content to disk, advance by `FILES_POLL`: the editor shows the new content, no bar.
  - `a_file_changed_on_disk_while_edited_asks`: open, type, write to disk, advance: `files-on-disk` reads `Changed on disk`, the editor keeps the typed text; click `files-keep`, then `SaveFile`: disk has the typed text. Again with `files-reload`: the editor shows the disk's text and `modified` is false.
  - `a_deleted_open_file_closes_unless_edited`: unedited and deleted: no `files-editor` after the poll; edited and deleted: the bar reads `Deleted on disk`, `SaveFile` recreates the file.
  - `an_unsaved_edit_survives_a_workspace_switch`: edit in workspace 1, switch to 2 and back: the editor still has the edit and `modified_files()` is 1.
- [ ] **Step 2:** The new tests fail.
- [ ] **Step 3:** Implement as described.
- [ ] **Step 4:** The tests pass; `make test` passes.
- [ ] **Step 5:** Commit "Open, edit and save files, and follow them on disk".

### Task 4: New file, new folder, rename and delete

**Files:**
- Modify: `crates/pulpo-desktop/src/files_view.rs`

**Interfaces:**
- Consumes: Task 1 `check_name`, `create`, `rename`, `trash`; Task 2's tree; Task 3's `open`.
- Produces: `Tree::context_menu` on the tree with `PopupMenuItem`s `New file`, `New folder`, `Rename`, `Delete`, in that order, as `sidebar.rs` builds its menu. On a file, New file and New folder act in its folder; on a folder, inside it; on the empty space below the rows (a right-click on the tree's column), in the root, with Rename and Delete absent.

Behavior:
- New file, New folder and Rename open a dialog like `actions::rename` (title `New file` / `New folder` / `Rename`, one field, Cancel and the primary button `Create` / `Rename`; Rename's field starts with the current name). Submit runs `check_name`, then the operation on a background thread; an error keeps the dialog open with its message under the field (`check_name`'s text, `A file or folder with that name already exists` for `AlreadyExists`, else the IO message). Success closes it, re-lists the parent, expands it, and a new file opens in the editor.
- Rename of the open file (or of a folder holding it) moves `OpenFile.path` along, keeping unsaved edits. Rename keeps the item's folder.
- Delete trashes at once, without asking (the Trash can undo it); a failure shows in a dialog with an OK button. Deleting the open file, or a folder holding it, closes it only when it is not modified; a modified one gets `OnDisk::Deleted`.
- Test ids: the dialog field `files-name`, the error `files-name-error`, buttons `files-name-ok` and `files-name-cancel`.

- [ ] **Step 1: Write the failing tests** in `files_view.rs`, driving the menu items through a `fn run_menu(view, path: Option<&str>, item: &str)` test helper that calls the same handler the menu item calls:
  - `new_file_creates_and_opens_it`: on `src`, `New file`, `x.rs`, submit: `src/x.rs` exists and empty, `src` is expanded and shows it, the editor has `src/x.rs` open.
  - `new_folder_refuses_an_existing_name`: on the root, `New folder`, `src`: `files-name-error` reads `A file or folder with that name already exists`, the dialog stays; `a/b` reads `A name can't contain /`.
  - `rename_moves_the_open_file_with_its_edits`: open `a.txt`, type, `Rename` to `c.txt`: disk has `c.txt` with the old content (unsaved), the editor shows `c.txt` still modified; `SaveFile` writes `c.txt`.
  - `delete_closes_an_unedited_open_file`: `FilesView` holds `trash: fn(&Path) -> io::Result<()>`, `files::trash` by default; the test sets a fake that removes the file, so it never touches the real Trash. Open `a.txt`, `Delete`: it is gone from the tree and the editor closed.
- [ ] **Step 2:** The new tests fail.
- [ ] **Step 3:** Implement as described.
- [ ] **Step 4:** The tests pass; `make test` passes.
- [ ] **Step 5:** Commit "Create, rename and trash files from the Files tree".

### Task 5: The tab, ⌘P and the Quit guard

**Files:**
- Modify: `crates/pulpo-desktop/src/shell.rs`, `crates/pulpo-desktop/src/keys.rs`, `crates/pulpo-desktop/src/main.rs`, `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`

**Interfaces:**
- Consumes: `FilesView::{new, focus_filter, modified_files}`.
- Produces:
  - `TABS[1]` loses its placeholder text; the Files tab body is `self.files`, an `Option<Entity<FilesView>>` created on first render like `self.changes`.
  - `FindFile` action, bound `cmd-p` globally, in the View menu as `Find a file` after `Files`; the Files tab's tooltip stays `hint("Files", ShowFiles)`. The Shell handles it: `show_tab(1)`, leave an expanded panel as it is, then `focus_filter`.
  - Hidden focus: like Changes, a focused `FilesView` (its handle `contains_focused`) in a hidden tab or panel hands focus back to the Shell (`hidden_focus` in `render`). `toggle_expanded`'s `in_panel` also counts the Files view.
  - Quit guard: `Quit` asks when `modified_files() > 0`: a dialog `Quit with unsaved changes?` saying `N files have unsaved changes.` (`1 file has` for one), Cancel and a danger button `Quit`. `keys::bind` keeps `cx.on_action(Quit)` for the no-window case; the Shell handles `Quit` first in its key context and stops propagation when it asks.
- Spec: the Files tab's first line becomes "A tree of the workspace's whole folder, lazily loaded: gitignored entries show dimmed, only `.git` is hidden; filtering and searching skip gitignored files." Under it, a "What the build decided" list with the five decisions from this plan's "Decisions this plan makes", one line each.

- [ ] **Step 1: Write the failing tests** in `shell.rs`, with its `open` helper and a scratch root:
  - `the_files_tab_shows_the_workspace_files`: click `tab-files`: the tree shows the root's entries and no `Arrives in slice 5` text.
  - `cmd_p_opens_the_files_tab_and_focuses_the_filter`: with the panel hidden and the Changes tab on, dispatch `FindFile`: the panel is shown, `tab-files` is selected and `files-filter` is focused.
  - `a_hidden_files_view_gives_back_its_focus`: focus the filter, click `tab-changes`: the Shell has focus.
  - `quit_asks_while_a_file_has_unsaved_changes`: with a modified open file, dispatch `Quit`: a dialog is open; with none modified, `Quit` opens no dialog.
- [ ] **Step 2:** The new tests fail.
- [ ] **Step 3:** Implement as described; update the spec.
- [ ] **Step 4:** `make test` passes. `git diff -U0 | grep '^+.*//'` lists only comments that say what the code can't.
- [ ] **Step 5:** Commit "Show the Files tab, find a file with ⌘P, and ask before quitting with unsaved files".
- [ ] **Step 6:** Screenshots in the sandbox harness (never synthetic clicks on the owner's screen): the Files tab with a file open, the filter, a search, the on-disk bar, beside the Changes tab for icon and text sizes. Then `make install`.
