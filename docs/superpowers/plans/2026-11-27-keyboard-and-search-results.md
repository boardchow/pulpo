# Keyboard Files and Changes, readable search results Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the Files and Changes tabs work from the keyboard and make `?` search results read like Claude Code's.

**Architecture:** Pulpo binds its own actions in narrow key contexts (`FilesFilter > Input`, `ChangesTree > Tree`, `Changes > Diff`) after the kit's, so they win at equal depth; a handler that does not apply calls `cx.propagate()` and gpui falls through to the next binding (the kit's). The diff line cursor lives in the vendored kit (`vendor/gpui-component/src/diff/state.rs`), next to the display rows it walks. `files.rs` gains match positions; `files_view.rs` and `changes_view.rs` gain the keys and the drawing.

**Tech Stack:** Rust 2024, gpui-kit 0.11 (gpui-pre, gpui-base, vendored gpui-component), nucleo-matcher 0.3.

**Spec:** `docs/superpowers/specs/2026-11-27-keyboard-and-search-results-design.md`

## Global Constraints

- `AGENTS.md`: smallest complete change, zero comments unless the why is invisible, no em dash anywhere, Pulpo words (project, workspace, terminal, files, changes).
- One 13px UI text size (`theme::text()`), code in the theme's mono font and size, 16px icons (`theme::icon_size()`), Pulpo Dark colors from `theme.rs`, no animations, `cursor_pointer()` on clickable rows, no tooltip on the filter field.
- One match background, `theme::match_bg()`, for filter letters and search matches.
- Keys: Up/Down/Enter in the field, Esc from the Files editor to the field, Up/Down/Enter in the Changes tree, Up/Down/Shift+Up/Down/Enter/Esc in the diff. No other new keys.
- `make test` passes at the end of every task.
- View tests that press keys need Pulpo's bindings: add `crate::keys::bind(cx)` after `crate::theme::apply(cx)` in the `open` helpers of `files_view.rs` and `changes_view.rs` tests.

## Review Focus

- A line with non-ASCII text before the match (`"é needle"`, `"İ needle"`) must not panic when cut or selected; the selected text in the editor is the match. Test in Task 1.
- Up/Down with an empty tree, no results, or "No matches" does nothing and never panics. Test in Task 3.
- The filter text changes while a row is selected: the new results select the best match, never an out-of-range row. Test in Task 3 (`enter_waits_for_the_new_filter_results` keeps passing).
- Esc in the Files editor with the find bar open closes the find bar and keeps focus in the editor. Test in Task 3.
- Esc with a comment draft open drops the draft and stays in the diff, never jumps to the tree. Test in Task 6.

---

### Task 1: Match positions in `files.rs`

**Files:**
- Modify: `crates/pulpo-desktop/src/files.rs` (`filter`, `Hit`, `grep`, tests)
- Modify: `crates/pulpo-desktop/src/files_view.rs` (callers only, so it compiles: `matches` keeps paths, results keep drawing `hit.text`)

**Interfaces:**
- Produces:
  - `pub const MAX_FILE_HITS: usize = 5;` (`MAX_HITS` stays 500)
  - `pub fn filter(files: &[String], query: &str) -> Vec<(String, Vec<u32>)>`: path and the matched char indices into the path, sorted ascending (nucleo `Pattern::indices`, then `sort_unstable` + `dedup`).
  - `pub struct Hit { pub path: String, pub line: usize, pub text: String, pub at: Range<usize>, pub column: Range<usize> }`: `text` is the line with leading whitespace trimmed, cut to start at most 12 chars before the match with a leading `…` when cut, at most 200 chars; `at` is the match's byte range in `text`; `column` is the match's byte range in the original, untrimmed line.
  - `pub struct Search { pub hits: Vec<Hit>, pub more: HashSet<String>, pub total: usize }`: `hits` keeps at most `MAX_FILE_HITS` per path; `more` holds the paths that had more; `total` counts every matching line, stopping the walk at `MAX_HITS`.
  - `pub fn grep(root: &Path, files: &[String], query: &str, cancelled: impl Fn() -> bool) -> Option<Search>`
- Matching stays smart-case and one hit per line (the first match on the line).

- [ ] **Step 1: Write the failing tests** in `files.rs` tests:

```rust
#[test]
fn filter_returns_the_matched_letters() {
    let files = ["src/main.rs", "Makefile"].map(String::from);
    let found = filter(&files, "ma");
    assert!(found.contains(&("Makefile".into(), vec![0, 1])));
    assert!(found.iter().any(|(path, at)| path == "src/main.rs" && at == &vec![4, 5]));
}

#[test]
fn grep_cuts_long_lines_around_the_match() {
    let root = crate::layout::scratch("files-grep-cut");
    write(&root, "a.txt", b"    let x = some_long_prefix_before_the_needle_here;\n\xc3\xa9 needle\n");
    let search = grep(&root, &["a.txt".into()], "needle", || false).unwrap();
    let hit = &search.hits[0];
    assert_eq!(hit.text, "\u{2026}_before_the_needle_here;");
    assert_eq!(&hit.text[hit.at.clone()], "needle");
    assert_eq!(hit.column, 40..46);
    let short = &search.hits[1];
    assert_eq!((short.text.as_str(), &short.text[short.at.clone()]), ("\u{e9} needle", "needle"));
}

#[test]
fn grep_keeps_five_hits_per_file_and_counts_them_all() {
    let root = crate::layout::scratch("files-grep-cap");
    write(&root, "a.txt", "hit\n".repeat(8).as_bytes());
    write(&root, "b.txt", b"hit\n");
    let search = grep(&root, &["a.txt".into(), "b.txt".into()], "hit", || false).unwrap();
    assert_eq!(search.hits.iter().filter(|h| h.path == "a.txt").count(), 5);
    assert_eq!(search.hits.last().unwrap().path, "b.txt");
    assert_eq!(search.more, HashSet::from(["a.txt".to_string()]));
    assert_eq!(search.total, 9);
}
```

Update `filter_ranks_close_matches_first` and `grep_is_smart_case_and_skips_binary_files` to the new return types.

- [ ] **Step 2: Run** `cargo test -p pulpo-desktop files::tests` and expect the new tests to fail to compile.
- [ ] **Step 3: Implement** `filter`, `Hit`, `Search`, `grep` as in Interfaces. Find the match on the original line with a case-folding search that returns byte offsets in the original line (compare char by char with `to_lowercase` when ignoring case; never slice the lowercased string with offsets meant for the original). Update the two `files_view.rs` call sites mechanically (`Found::Paths` keeps `Vec<(String, Vec<u32>)>`, `Found::Hits` carries `Search`).
- [ ] **Step 4: Run** `make test` and expect PASS.
- [ ] **Step 5: Commit** `git commit -am "Keep where filter and search matched"`

### Task 2: Clear button and marked filter letters

**Files:**
- Modify: `crates/pulpo-desktop/src/theme.rs` (add `match_bg`)
- Modify: `crates/pulpo-desktop/src/files_view.rs` (field suffix, `matches`, `file_tree` row label)

**Interfaces:**
- Consumes: `files::filter` from Task 1.
- Produces: `pub fn match_bg() -> Hsla` in `theme.rs`, starting value `rgb(0x5C4813)` (tune against Claude's screenshot in Task 7); `FilesView.matches: Vec<(String, Vec<u32>)>`.

- [ ] **Step 1: Write the failing tests** in `files_view.rs`:

```rust
#[gpui_kit::test]
fn the_clear_button_shows_while_the_field_has_text(cx: &mut TestAppContext) {
    let root = root(&[("a.txt", "")]);
    let (handle, _, view) = open(cx, &[&root]);
    assert!(label(cx, handle, "files-filter-clear").is_none());
    type_filter(cx, handle, &view, "a");
    act(cx, handle, |window, cx| window.click("files-filter-clear", cx));
    assert_eq!(view.read_with(cx, |view, cx| view.filter.read(cx).value().to_string()), "");
    assert_eq!(label(cx, handle, "files-filter-shortcut").as_deref(), Some("\u{2318}P"));
}

#[gpui_kit::test]
fn filter_rows_mark_the_matched_letters(cx: &mut TestAppContext) {
    let root = root(&[("src/main.rs", ""), ("Makefile", "")]);
    let (handle, _, view) = open(cx, &[&root]);
    type_filter(cx, handle, &view, "ma");
    assert_eq!(label(cx, handle, "files-marked-Makefile").as_deref(), Some("Ma"));
    assert_eq!(label(cx, handle, "files-marked-src/main.rs").as_deref(), Some("ma"));
}
```

- [ ] **Step 2: Run** `cargo test -p pulpo-desktop files_view` and expect both to fail.
- [ ] **Step 3: Implement.** Suffix: while the field has text, `theme::icon_button("files-filter-clear", Icon::new(IconName::Close).text_color(muted))` that cleans the filter and focuses it; while empty, the ⌘P hint as today; no tooltip. Row label: when the filter is not empty and the row is a file in `matches`, map the path indices onto the label (`label` is the path's tail, offset = path chars minus label chars) and draw `StyledText::new(label).with_highlights(...)` with `background_color: Some(theme::match_bg())`; give that label `.id(format!("files-marked-{path}")).test_support().aria_label(<the marked letters joined>)`.
- [ ] **Step 4: Run** `make test` and expect PASS.
- [ ] **Step 5: Commit** `git commit -am "Clear the Files filter with a button and mark the letters it matched"`

### Task 3: Keyboard in the Files tree and filtered tree

**Files:**
- Modify: `crates/pulpo-desktop/src/keys.rs` (actions, bindings)
- Modify: `crates/pulpo-desktop/src/files_view.rs`

**Interfaces:**
- Produces:
  - Actions `SelectPrevious`, `SelectNext` in `keys.rs`, bound `up`/`down` in `Some("FilesFilter > Input")`; the field's wrapper div gets `.key_context("FilesFilter")` and the two `on_action` listeners.
  - `fn step(&mut self, by: isize, cx: &mut Context<Self>)` in `FilesView`: moves the tree's selected index by one, clamped to the rows, skipping disabled rows ("Loading…", "Empty"), scrolls it into view with `scroll_to_item(ix, ScrollStrategy::Nearest)` (Task 4 extends it to results).
  - `fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>)`: Enter from the field. A file row opens with focus; a folder row toggles. Replaces today's `PressEnter` body.
  - `Opening` gains `focus: bool`; `open(path, line, focus, window, cx)` gains the flag (click paths pass `false`), and `install`/the same-file branch focus the editor when it is set.
  - Folder toggle: in the plain tree, flip `Folder.expanded` the way `toggle` does (load if needed) and `show_tree`; in the filtered tree, `entry.item().clone().expanded(!entry.is_expanded())` (the state is shared) then `set_items` with the depth-0 items and restore the selection.
  - New filter results select the row of `matches[0]`.
  - The editor wrapper (`files-editor`) handles the kit's `Escape` (it only reaches there when the editor has nothing to dismiss) by focusing the filter field.

- [ ] **Step 1: Write the failing tests** in `files_view.rs` (`selected` reads `view.items.read(cx).selected_item()` id; `focused_editor` checks the open file's `state.focus_handle(cx).is_focused(window)`):

```rust
#[gpui_kit::test]
fn arrows_and_enter_in_the_field_open_a_file_and_esc_comes_back(cx: &mut TestAppContext) {
    let root = root(&[("src/main.rs", "fn main() {}\n"), ("a.txt", "one\n")]);
    let (handle, _, view) = open(cx, &[&root]);
    type_filter(cx, handle, &view, "");
    press(cx, handle, "down");
    assert_eq!(selected(cx, &view).as_deref(), Some("src"));
    press(cx, handle, "enter");
    assert_eq!(rows(cx, &view), [(0, "src".into()), (1, "main.rs".into()), (0, "a.txt".into())], "Enter opens the folder");
    press(cx, handle, "down");
    press(cx, handle, "enter");
    assert_eq!(open_path(cx, &view).as_deref(), Some("src/main.rs"));
    assert!(focused_editor(cx, handle, &view));
    press(cx, handle, "escape");
    assert!(focused_filter(cx, handle, &view));
    assert_eq!(selected(cx, &view).as_deref(), Some("src/main.rs"));
}

#[gpui_kit::test]
fn a_new_filter_selects_the_best_match_and_arrows_stop_at_the_ends(cx: &mut TestAppContext) {
    let root = root(&[("src/main.rs", ""), ("Makefile", "")]);
    let (handle, _, view) = open(cx, &[&root]);
    type_filter(cx, handle, &view, "Makefile");
    assert_eq!(selected(cx, &view).as_deref(), Some("Makefile"));
    press(cx, handle, "down");
    press(cx, handle, "down");
    assert_eq!(selected(cx, &view).as_deref(), Some("Makefile"), "the last row stays selected");
    assert_eq!(view.read_with(cx, |view, cx| view.filter.read(cx).value().to_string()), "Makefile", "the field keeps its text");
}

#[gpui_kit::test]
fn arrows_with_nothing_to_select_do_nothing(cx: &mut TestAppContext) {
    let root = root(&[("a.txt", "")]);
    let (handle, _, view) = open(cx, &[&root]);
    type_filter(cx, handle, &view, "zzz");
    press(cx, handle, "down");
    press(cx, handle, "enter");
    assert_eq!(open_path(cx, &view), None);
}

#[gpui_kit::test]
fn esc_in_the_editor_closes_its_find_bar_first(cx: &mut TestAppContext) {
    let root = root(&[("a.txt", "one\n")]);
    let (handle, _, view) = open(cx, &[&root]);
    type_filter(cx, handle, &view, "a.txt");
    press(cx, handle, "enter");
    act(cx, handle, |window, cx| window.dispatch_action(Box::new(crate::keys::FindInFile), cx));
    press(cx, handle, "escape");
    assert!(!focused_filter(cx, handle, &view));
    press(cx, handle, "escape");
    assert!(focused_filter(cx, handle, &view));
}
```

- [ ] **Step 2: Run** `cargo test -p pulpo-desktop files_view` and expect them to fail.
- [ ] **Step 3: Implement** the Interfaces above. Keep `enter_waits_for_the_new_filter_results` passing: Enter with stale results opens nothing.
- [ ] **Step 4: Run** `make test` and expect PASS.
- [ ] **Step 5: Commit** `git commit -am "Move through the Files tree from the filter field and open with Enter"`

### Task 4: Search results like Claude's

**Files:**
- Modify: `crates/pulpo-desktop/src/files_view.rs` (`hits: Option<Search>`, `hit: Option<usize>`, `results`, `step`, `activate`, `open`)

**Interfaces:**
- Consumes: `files::Search`, `Hit.at`, `Hit.column` (Task 1), `theme::match_bg` (Task 2), `step`/`activate`/`open(.., focus, ..)` (Task 3).
- Produces: element ids `files-count` (label is the count text), `files-header-{ix}` (label = path, role Heading), `files-hit-{ix}` (label `"{path} line {n}"`, role Button, `aria_selected` when selected), `files-more-{path}`; a `ScrollHandle` on `files-hits`.
- Count text: `"1 match"`, `"{n} matches"`, `"500+ matches"` when `total == MAX_HITS`.
- Header row: `Icon::new(LucideIcon::File)` 16px muted, the file name, then its folder muted (nothing for a root file).
- Hit row: line number muted, then `StyledText` of `hit.text` in the mono font with `at` on `theme::match_bg()`, `truncate()`; rounded 6px; the selected hit has a 1px `cx.theme().primary` border, the others a transparent one so rows don't shift. After a path in `search.more`, a muted "More matches in this file." row the selection skips.
- New results select hit 0; a click on a hit selects it too. Enter or a click opens the hit's file at `hit.line` and selects `hit.column` on that line (`set_cursor_position` then `set_selected_range` with the line's start offset plus `column`), for a new file and for the file already open.

- [ ] **Step 1: Write the failing tests:**

```rust
#[gpui_kit::test]
fn search_results_count_group_and_cap_hits(cx: &mut TestAppContext) {
    let root = root(&[("a.txt", &"needle\n".repeat(7)), ("bin/run", "x needle\n")]);
    let (handle, _, view) = open(cx, &[&root]);
    type_filter(cx, handle, &view, "?needle");
    assert_eq!(label(cx, handle, "files-count").as_deref(), Some("8 matches"));
    assert!(label(cx, handle, "files-more-a.txt").is_some());
    assert_eq!(label(cx, handle, "files-hit-5").as_deref(), Some("bin/run line 1"));
}

#[gpui_kit::test]
fn enter_on_a_hit_opens_it_with_the_match_selected(cx: &mut TestAppContext) {
    let root = root(&[("a.txt", "x\n  find the needle\n")]);
    let (handle, _, view) = open(cx, &[&root]);
    type_filter(cx, handle, &view, "?needle");
    press(cx, handle, "enter");
    let (line, picked) = view.read_with(cx, |view, cx| {
        let state = view.open_file().unwrap().state.read(cx);
        (state.cursor_position().line, state.selected_text(cx))
    });
    assert_eq!((line, picked.as_str()), (1, "needle"));
    assert!(focused_editor(cx, handle, &view));
}
```

Keep `a_question_mark_searches_inside_files` and `a_search_hit_opens_its_line` passing (headers are now `files-header-{ix}` with role Heading, label = path). Use the kit's real name for "selected text" on `EditorState`/`InputState` if it differs.

- [ ] **Step 2: Run** `cargo test -p pulpo-desktop files_view` and expect the new tests to fail.
- [ ] **Step 3: Implement** the Interfaces above; `step` and `activate` work on the hits when the field starts with `?`.
- [ ] **Step 4: Run** `make test` and expect PASS.
- [ ] **Step 5: Commit** `git commit -am "Show search results like Claude's and open the match with Enter"`

### Task 5: Line cursor in the vendored diff

**Files:**
- Modify: `vendor/gpui-component/src/diff/mod.rs` (actions and bindings)
- Modify: `vendor/gpui-component/src/diff/state.rs` (`keyboard_select`)
- Test: `vendor/gpui-component/src/diff/tests.rs`

**Interfaces:**
- Produces:
  - Private actions `MoveUp`, `MoveDown` bound to `up`/`down` in `Some("Diff")` instead of `ScrollUp`/`ScrollDown` (drop those two actions and their handlers); handlers call `keyboard_select(∓1, false, ..)` behind `body_focused`.
  - `pub(crate) fn keyboard_select(&mut self, direction: isize, extend: bool, window, cx)` keeps its signature. New behavior: from the cursor's display row (`source_row`), step through `self.rows` to the next row whose `row_position` is a source line from a `DisplayRow::Code` row, skipping headers, notices, hunk and fold rows and conflict headings; without `extend` it may cross into the next or previous file; with `extend` it stops at the file's edge (the anchor's file). With no cursor, start at the first `Code` row at or below the list's top row. At the first or last line nothing moves. The selection is `select_user_range(anchor, position)`, which already makes a cross-side `DiffLineRange` via `range_between`; it scrolls with `scroll_to_reveal_item` as today.
- Shift+Up/Down keep their bindings (`ExtendUp`/`ExtendDown`).

- [ ] **Step 1: Write the failing test** in `diff/tests.rs` next to the existing `keyboard_select` tests, on two files where the first has a deleted then an added line:

```rust
// Patch: file a.txt "-two\n+2" between context "one" and "three"; file b.txt one added line "new".
state.keyboard_select(1, false, window, cx); // first press: first line at the top
assert_eq!(state.selected_lines(), Some(DiffLineRange::new("a.txt", DiffSide::Modified, 1, 1)));
state.keyboard_select(1, false, window, cx);
assert_eq!(state.selected_lines(), Some(DiffLineRange::new("a.txt", DiffSide::Original, 2, 2)), "a deleted line is a stop");
state.keyboard_select(1, true, window, cx);
assert_eq!(state.selected_lines(), Some(DiffLineRange::new("a.txt", DiffSide::Original, 2, 2).with_end_side(DiffSide::Modified)));
state.keyboard_select(1, false, window, cx);
state.keyboard_select(1, false, window, cx);
assert_eq!(state.selected_lines().unwrap().path().as_ref(), "b.txt", "Down carries on into the next file");
state.keyboard_select(1, true, window, cx);
assert_eq!(state.selected_lines().unwrap().path().as_ref(), "b.txt", "Shift+Down stays in its file");
```

Write the exact expected ranges after reading `range_between`; the stops above (context, deleted, added, next file) are the requirement.

- [ ] **Step 2: Run** `cargo test --manifest-path vendor/gpui-component/Cargo.toml --lib diff::tests` and expect the new test to fail and the existing `keyboard_select` tests to pass.
- [ ] **Step 3: Implement** as in Interfaces; update existing tests only where they asserted one-side-only steps.
- [ ] **Step 4: Run** the same command plus `make test` and expect PASS.
- [ ] **Step 5: Commit** `git commit -am "Move a line cursor through the diff with the arrow keys"`

### Task 6: Keyboard in the Changes tree and diff

**Files:**
- Modify: `crates/pulpo-desktop/src/keys.rs` (actions, bindings)
- Modify: `crates/pulpo-desktop/src/changes_view.rs`

**Interfaces:**
- Consumes: the diff's Up/Down/Shift keys from Task 5; `ChangesView::open(&DiffLineRange, ..)` as today.
- Produces:
  - Actions `FocusDiff` (`enter` in `Some("ChangesTree > Tree")`), `FocusTree` (`escape` in `Some("Changes > Diff")`), `CommentLines` (`enter` in `Some("Changes > Diff")`).
  - `ChangesView.focus: FocusHandle`, tracked on the root div with `.key_context("Changes")`; `Focusable` returns it; `cx.on_focus(&focus, window, ..)` passes focus on to the diff, so the shell's focus checks cover the tree and the diff and focusing the view still lands in the diff. The tree column wraps the tree in `.key_context("ChangesTree")`.
  - A click on a tree row also focuses the tree (`TreeState::focus`).
  - `cx.observe_in(&items, ..)`: when the tree has focus and its selected row is a file different from `viewing`, `scroll_to` it.
  - `FocusDiff`: on a file row, focus the diff and put the cursor on the file's first line (`set_selected_lines` with its first source line, then `scroll_to_line`); on a folder row, `cx.propagate()` so the tree's own Enter folds it.
  - `FocusTree`: when the tree is shown, focus it with the shown file selected; else `cx.propagate()`.
  - `CommentLines`: with `state.selected_lines()` and no focused draft, `self.open(&range, ..)`; else propagate.
  - `close()` (Esc or save of a draft) leaves a one-line selection on the range's last line instead of clearing it.

- [ ] **Step 1: Write the failing tests** in `changes_view.rs` (`set_tree(true, ..)` first; `press(cx, handle, key)` = `act(.., |w, cx| w.press(key, cx))`; files `c.txt`, `d.txt` of 60 lines as in `a_tree_click_marks_that_file`):

```rust
#[gpui_kit::test]
fn arrows_in_the_tree_scroll_the_diff_and_enter_moves_into_it(cx: &mut TestAppContext) {
    // click the "a.txt" row, then:
    press(cx, handle, "down");
    assert_eq!(viewing(cx, &view).as_deref(), Some("b.txt"));
    press(cx, handle, "enter");
    assert!(diff_focused(cx, handle, &view));
    assert_eq!(view.read_with(cx, |v, cx| v.state.read(cx).selected_lines()), Some(DiffLineRange::new("b.txt", DiffSide::Modified, 1, 1)));
    press(cx, handle, "escape");
    assert!(tree_focused(cx, handle, &view));
}

#[gpui_kit::test]
fn shift_arrows_and_enter_comment_on_lines(cx: &mut TestAppContext) {
    // focus the diff, then:
    for key in ["down", "down", "down", "shift-down", "enter"] {
        press(cx, handle, key); // "one", deleted "two", added "2", then "three"
    }
    act(cx, handle, |w, cx| w.input("These", cx));
    press(cx, handle, "enter");
    assert_eq!(lines(&sent_comments(&sent)), Some((2, 3)));
}

#[gpui_kit::test]
fn esc_drops_a_draft_and_stays_in_the_diff(cx: &mut TestAppContext) {
    draft_on(cx, handle, &view, 2, 3);
    press(cx, handle, "escape");
    assert_eq!(draft_text(cx, &view), None);
    assert!(diff_focused(cx, handle, &view));
    assert_eq!(view.read_with(cx, |v, cx| v.state.read(cx).selected_lines()), Some(DiffLineRange::new("a.txt", DiffSide::Modified, 3, 3)));
}
```

Fill in the exact first lines from the `repo(true)` fixture (`a.txt` "one\n2\nthree\n" against "one\ntwo\nthree\n", `b.txt` "new\n").

- [ ] **Step 2: Run** `cargo test -p pulpo-desktop changes_view` and expect them to fail.
- [ ] **Step 3: Implement** the Interfaces above; run the shell tests that touch Changes focus (`cargo test -p pulpo-desktop shell`).
- [ ] **Step 4: Run** `make test` and expect PASS.
- [ ] **Step 5: Commit** `git commit -am "Move through the changed files and comment on lines from the keyboard"`

### Task 7: Screenshots, rebase, install

**Files:** none in the repo unless a screenshot shows a fix (then the file it touches, with its own commit).

- [ ] **Step 1:** Build the screenshot harness in a throwaway detached worktree with the env hooks (`PULPO_SHOT_TAB`, `PULPO_SHOT_OPEN`, `PULPO_SHOT_DRAFT`, plus one for the filter text if needed), `CARGO_TARGET_DIR=target/shot`, `HOME`/`XDG_STATE_HOME`/`XDG_CONFIG_HOME` under `$TMPDIR/pk`. No synthetic clicks or keys on the owner's screen; push state through env hooks or the sandbox server's socket.
- [ ] **Step 2:** Capture: the field with text and its ×, a filter `ma` with marked letters, a `?` search with the count line, headers, highlighted matches, a "More matches in this file." row and the selected hit outline, the Changes diff with a keyboard selection. Compare with the owner's two screenshots and the visual rules; tune `match_bg` and row metrics; commit fixes.
- [ ] **Step 3:** `git rebase main` (local main), then `make test` and expect PASS.
- [ ] **Step 4:** `make install` and expect `/Applications/Pulpo.app` refreshed. Leave the merge into main to the owner.
