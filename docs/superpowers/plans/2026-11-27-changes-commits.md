# Changes Commits Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A folding Commits section under the Changes tab's file tree: "All changes", then one row per branch commit; clicking one shows only that commit's diff, read-only.

**Architecture:** `pulpo-server::changes` gains `commits(root)` and `commit_patch(root, sha)` beside `base` and `patch`. The app's existing 2 s background poll in `ChangesView` also reads the commit list and, when a commit is selected, that commit's patch, which it shows instead of the branch patch. The branch patch still drives comment following and the tab counter.

**Tech Stack:** Rust, GPUI via gpui-kit 0.11 (`ListItem`, `Diff`, `TreeState`), git CLI.

**Spec:** `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`, Changes tab (the Commits bullet and the "Commits (owner, 2026-11-27)" build decision).

## Global Constraints

- `AGENTS.md`: smallest complete change, zero comments unless a non-obvious why, no em dash anywhere, `make test` passes.
- One 13px UI text size (`theme::text()`), 16px icons (`theme::icon_size()`), Pulpo Dark colors from the theme, no animations, pointer on clickable rows.
- Row meta format: `<short sha> · <author> · <time ago>` (U+00B7 middle dot), muted.
- Tree column stays 220 px; the Commits section is docked at its bottom, the list scrolls past half the column.
- A selected commit's diff is read-only: no + gutter marker, no comment annotations, no comment tints.
- The tab counter (`ChangesView::files()`) is always the branch's file count.
- Keep to `changes_view.rs` and `changes.rs`; another session edits `files_view.rs` and `shell.rs`.

## Review Focus

- A selected commit that vanishes (amend, rebase, reset): view returns to All changes on the next poll, no stale diff. Test in Task 2.
- A workspace that is a subfolder of its repo: commits list only commits touching that folder, paths relative. Test in Task 1.
- The default branch, or a branch without commits past its base: no section at all. Test in Task 1 (empty list).
- A draft comment being written when a commit is clicked: the draft is kept and comes back under All changes; focus leaves the hidden input. Covered by the existing `hides_focus`; checked in review.
- A branch whose diff is empty but has commits (commits that cancel out): the tree column with Commits still shows so you can pick a commit. Checked in the screenshot pass.

---

### Task 1: Commit list and commit patch in the server crate

**Files:**
- Modify: `crates/pulpo-server/src/changes.rs`

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, PartialEq)] pub struct Commit { pub sha: String, pub subject: String, pub author: String, pub time: i64 }` (`sha` short, `time` unix seconds of the commit date).
  - `pub fn commits(root: &Path) -> Vec<Commit>`: newest first, `git log --format=%h%x00%an%x00%ct%x00%s <base>..HEAD -- .`; empty when `base(root) == "HEAD"`.
  - `pub fn commit_patch(root: &Path, sha: &str) -> String`: the `sha^` to `sha` diff with `patch`'s flags, through `cap`.
  - `patch` and `commit_patch` share one private helper for the `diff` arguments.

- [ ] **Step 1: Write the failing tests** in `changes.rs` tests, using the existing `repo`, `commit`, `g` helpers:

```rust
#[test]
fn a_branch_lists_its_commits_newest_first() {
    // main: a.txt; origin/main = HEAD; feat: one.txt then two.txt
    let list = commits(&dir);
    assert_eq!(list.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["two.txt", "one.txt"]);
    assert_eq!((list[0].author.as_str(), list[0].sha.len() >= 7), ("t", true));
    let shown = commit_patch(&dir, &list[1].sha);
    assert!(shown.contains("diff --git a/one.txt b/one.txt") && !shown.contains("two.txt") && !shown.contains("a.txt"));
}

#[test]
fn the_default_branch_has_no_commits_to_list() {
    // main with two commits, origin/main = HEAD
    assert!(commits(&dir).is_empty());
}

#[test]
fn a_subfolder_lists_only_commits_touching_it() {
    // main: sub/a.txt; feat: top.txt, then sub/b.txt
    let list = commits(&dir.join("sub"));
    assert_eq!(list.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["sub/b.txt"]);
    assert!(commit_patch(&dir.join("sub"), &list[0].sha).contains("diff --git a/b.txt b/b.txt"));
}
```

- [ ] **Step 2: Run** `cargo test -p pulpo-server changes::` and see the three fail to compile.
- [ ] **Step 3: Implement** `Commit`, `commits`, `commit_patch` and the shared diff helper. Parse each output line with `splitn(4, '\0')`, skipping malformed lines.
- [ ] **Step 4: Run** `cargo test -p pulpo-server changes::` and see all pass.
- [ ] **Step 5: Commit** `git commit -m "List a branch's commits and read one commit's patch"`.

### Task 2: Commits section in the Changes tab

**Files:**
- Modify: `crates/pulpo-desktop/src/changes_view.rs`

**Interfaces:**
- Consumes: `changes::{commits, commit_patch, Commit}` from Task 1.
- Produces: no new public API. `files()` keeps returning the branch's file count.

- [ ] **Step 1: Write the failing tests** in `changes_view.rs` tests:

```rust
#[test]
fn time_ago_is_short() {
    assert_eq!([ago(5), ago(60), ago(3_599), ago(7_200), ago(86_400 * 3), ago(86_400 * 45), ago(86_400 * 800)], ["now", "1m ago", "59m ago", "2h ago", "3d ago", "1mo ago", "2y ago"]);
}

#[gpui_kit::test]
fn a_selected_commit_shows_only_its_files(cx: &mut TestAppContext) {
    // repo(false), origin/main = HEAD, branch feat committing c.txt, then b.txt edited uncommitted
    // open; assert commits listed (1), files() == 2, paths == ["b.txt", "c.txt"]
    // select the commit (view.select(Some(sha))), run_until_parked:
    assert_eq!(paths(cx, &view), ["c.txt"]);
    assert_eq!(view.read_with(cx, |view, _| view.files()), 2, "the tab still counts the branch");
    // amend the commit so its sha vanishes, advance_clock(CHANGES_POLL), run_until_parked:
    assert_eq!(paths(cx, &view), ["b.txt", "c.txt"], "a vanished commit goes back to All changes");
}
```

- [ ] **Step 2: Run** `cargo test -p pulpo-desktop changes_view` and see them fail to compile.
- [ ] **Step 3: Implement** in `ChangesView`:
  - Fields `commits: Vec<Commit>`, `commit: Option<String>` (selected sha, `None` = All changes), `branch_files: usize`, `branch: String` (last branch patch, for `follow`'s skip check), `commits_open: bool` (starts `true`).
  - Move the poll loop out of `watch` into `fn poll(&mut self, cx)`; `watch` resets `commit` to `None` and calls it; `fn select(&mut self, sha: Option<String>, window, cx)` sets `commit`, focuses the diff state and calls `poll` so the switch shows at once.
  - Each poll, in the background: branch patch, `commits`, and when the selected sha is still listed, `commit_patch` as the shown patch (else the branch patch and selection `None`); parse the shown patch, and the branch patch too when they differ, for `branch_files`.
  - `files()` returns `branch_files`. In commit mode: no gutter markers, annotations or decorations.
  - Tree column: `v_flex` with the file tree `flex_1 min_h_0` and, when `commits` is non-empty, the section: header row (chevron `ChevronDown`/`ChevronRight` at `theme::icon_size()`, "Commits", count right in muted, pointer, toggles `commits_open`), then a scrollable list `max_h(relative(0.5))` of `ListItem`s rounded 6 px, `.selected(..)`: "All changes", then each commit as subject (truncate) over muted `"{sha} \u{b7} {author} \u{b7} {ago}"`.
  - With the tree hidden and a commit selected, one muted line above the diff: `"{sha} {subject}"`, truncated.
  - When the shown diff is empty but commits exist and the tree is on, keep the column and put "No changes" on the right only.
  - `fn ago(secs: i64) -> String`: now (< 60 s), m, h, d (< 30 d), mo (< 365 d), y.
- [ ] **Step 4: Run** `make test` and see it pass.
- [ ] **Step 5: Screenshots** in the sandbox harness: tree on with commits, a commit selected, section folded, tree hidden with a commit selected; check 13px text, 16px icons, colors, pointer.
- [ ] **Step 6: Commit** `git commit -m "Show a branch's commits under the Changes tree and a commit's own diff"`.
