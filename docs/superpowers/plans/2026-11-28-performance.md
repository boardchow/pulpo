# Performance: memory, redraws and polling Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Remove the three costs the 2026-11-28 audit measured (memory the highlighter keeps forever, full-window redraws while an agent works, polling that never pauses) and the smaller ones around them, without changing what the owner sees.

**Source:** the audit report "Pulpo Desktop performance report" (https://claude.ai/artifact/Hr1YeD4XzvJATLFCWgrY8V). Every number below comes from it. Nothing in this plan is implemented yet.

**Tech Stack:** Rust 2024, gpui-kit 0.11 on gpui-pre 0.3.14, the vendored kit in `vendor/gpui-component` (syntect 5.3, two-face 0.4.5), the `git` CLI.

## Baseline (2026-11-28, Apple M5, window near full screen on a 3024 x 1964 display)

| What | Measured |
|---|---|
| Window memory | 66 MB fresh, 336 to 362 MB after 9 to 10 hours. Its heap: 14 MB fresh, 139 to 170 MB |
| Memory kept after highlighting 17 languages once | 347 MB today, 25 MB with Oniguruma |
| Window CPU while an agent works | 40 to 44% of a core |
| One Changes poll (every 2 s) | 97 to 126 ms, 6 to 9 git processes, one more per untracked file |
| Starting git from the window | 5.8 ms with `fork` (today), 1.9 ms with `posix_spawn` |
| One Claude agent | 44 MB `npx` launcher + 79 MB adapter + 200 to 280 MB CLI |
| Saved chats | 10.6 MB, of which 55% is fields Pulpo never reads. Opening a 5 MB chat stalls the server loop for 17 ms |
| Window GPU memory | 59 MB, of which 46 MB is 22 draw buffers of 2 MiB each. A fresh window had about 8 MB |
| Window frame buffers | 5 of 23 MB each (116 MB). Fixed by the display link GPUI uses, see "Later" |
| Server | 15 MB, 0.1 to 0.2% CPU. Not a target |

## How to run this plan

Each track touches its own files, so one agent per track can work at the same time, each in its own workspace. Inside a track, do the tasks in order.

| Track | Tasks | Files it owns |
|---|---|---|
| A. Highlighter memory | A1, A2 | `vendor/gpui-component/**`, the `[patch.crates-io]` comment in `Cargo.toml`, one test in `chat_view.rs` |
| B. Redraws | B1, B2 | `spin.rs`, the panel content in `shell.rs`, one observer line each in `changes_view.rs` and `files_view.rs` |
| C. Git polling | C1, C2, C3, C4 | `changes.rs`, `git.rs`, `scripts.rs`, the poll in `changes_view.rs`, `watch_branch` in `shell.rs` |
| D. Files polling | D1, D2 | the poll and `toggle` in `files_view.rs` |
| E. Chat data | E1, E2, E3, E4 | `chat.rs`, `chats.rs`, `transcript.rs`, the image rows in `chat_view.rs`, the drop handler in `composer.rs` |
| F. Processes and build | F1, F2, F3, F4 | `agents.rs`, `AGENTS.md`, `[profile.release]` in `Cargo.toml`, `screen.rs` |
| G. GPU memory | G1 | `vendor/gpui-pre-apple/**` (new), one line in `[patch.crates-io]` |

Tracks B, C and D touch `shell.rs`, `changes_view.rs` and `files_view.rs` in different places. Merge them one after the other and rebase, the hunks do not overlap. Tracks A and G both edit the `[patch.crates-io]` block of `Cargo.toml`: merge one, then rebase the other.

If one agent does everything, the order with the most gain first is: A1, B1, G1, C1, C2, C4, F1, then the rest.

## Global Constraints

- AGENTS.md rules: smallest complete change, zero comments by default, `shortcut:` notes for known limits, `make test` passes.
- Never depend on gpui directly: `use gpui_kit::*`. No new crates. The one exception is Oniguruma, which comes in through syntect's own feature (Task A1).
- Pulpo's words: project, workspace, terminal, files, changes. Never the em dash, in code, UI text, docs or commits.
- No change the owner can see, except the decisions listed below.
- Do not run `make install` from a task branch: it replaces the owner's running app and upgrades their server. The owner installs once after the merges.
- Never open a window on the owner's screen to measure. Use headless tests (`gpui_kit::test`, `TestAppContext`).
- When a task says "measure", put the before and after numbers in the commit message body.

## Decisions this plan makes (the owner reviews these)

1. The three working indicators tick 30 times a second and no longer on every screen refresh (B1). They should look the same. If they look choppy, the fallback is 60.
2. The Changes, Files and branch polls stop while the window is not the active one, and run once at the moment it becomes active again (C4, D2). The changed-files count can be old while Pulpo is in the background.
3. A Changes tab that was hidden highlights its code when it is first shown, not before (A2). Code can appear without colors for an instant after the tab is opened.
4. New chat entries are saved without `_meta`, `rawInput` and `rawOutput` (E1). Entries already saved keep them.
5. The default Claude agent starts through `sh` so that no `npx` process stays behind (F1). The owner's existing `~/.config/pulpo-desktop/agents.toml` needs the same edit by hand, shown in F1.
6. The highlighter gains a C library, Oniguruma, built by cargo (A1).
7. The release build gets slower to compile if F3 is kept.
8. A third vendored GPUI crate, `vendor/gpui-pre-apple` (1.1 MB of source), carries a one-line change (G1).

## Review Focus

1. A cached view never shows old content: every model change its render depends on still reaches it. (B2 tests, which must not use `render_frame`.)
2. A paused poll always runs again when the window becomes active, and comment following still works after a pause. (C4, D2 tests.)
3. Highlight colors are unchanged with Oniguruma: spot check Rust, TypeScript, Markdown and a diff. (A1.)
4. Chats saved before E1 and E2 still open, and a chat with several sessions shows only the last one, as today. (E2 tests.)
5. The agent still starts, stops with its whole process group, and survives a server upgrade. (F1, `tests/chat.rs`, the ignored `real_claude` test.)

## How to measure

The real app, after the owner installs a merged build:

```sh
PID=$(pgrep -f 'Pulpo.app/Contents/MacOS/pulpo-desktop$')   # the window; the server's command ends with "serve"
footprint $PID | head -12                                    # memory, the number Activity Monitor shows
top -l 2 -s 3 -pid $PID -stats pid,cpu,power | tail -1       # CPU over 3 seconds
sample $PID 4 -file /tmp/pulpo.sample                        # where the time goes
```

Headless tests:

- A window that is dirty draws by itself when `cx.run_until_parked()` returns, and that draw reuses cached views. `window.render_frame(cx)` refreshes everything, so it hides a cached view that went stale.
- The test text system is a stand-in. Frame times in tests are far lower than in the app: compare them with each other, never with the app.
- macOS does not let tools read the heap of the installed app. To see what holds memory, measure inside a test process:

```rust
#[repr(C)]
#[derive(Default)]
struct MallocStats {
    blocks_in_use: u32,
    size_in_use: usize,
    max_size_in_use: usize,
    size_allocated: usize,
}

unsafe extern "C" {
    fn malloc_zone_statistics(zone: *mut std::ffi::c_void, stats: *mut MallocStats);
}

fn heap() -> usize {
    let mut stats = MallocStats::default();
    unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
    stats.size_in_use
}
```

---

## Track A: highlighter memory

### Task A1: Compile grammars with Oniguruma

**Finding (measured):** the first time a language is highlighted, syntect compiles its grammar with `fancy-regex` and keeps it for the life of the process, in the static set at `vendor/gpui-component/src/highlighter/syntect_backend.rs:31`. One small block keeps 101 MB for TypeScript, 104 MB for TSX, 24 MB for HTML, 22 MB for Markdown, 6 MB for Rust. With syntect's Oniguruma engine the same blocks keep 5.9, 6.2, 1.0, 1.6 and 0.7 MB. The 256 unit tests of `pulpo-desktop` passed with the switch.

**Files:**
- Modify: `vendor/gpui-component/Cargo.toml` (`[dependencies.syntect]` features at line 378, `[dependencies.two-face]` features at line 388)
- Modify: `Cargo.toml` (the comment above `[patch.crates-io]`)
- Modify: `Cargo.lock` (cargo updates it)
- Test: `crates/pulpo-desktop/src/chat_view.rs` tests

- [ ] **Step 1: Write the failing test** in `chat_view.rs` tests, with the `heap()` helper from "How to measure" and the existing `open`, `apply`, `chat`, `prompt`, `chunk` helpers:

```rust
const TYPESCRIPT: &str = r#"```typescript
import type { Request, Response } from "express";
type Result<T, E = Error> = { ok: true; value: T } | { ok: false; error: E };
export abstract class Repo<T extends { id: string }> {
  private readonly cache = new Map<string, T>();
  constructor(protected readonly table: string) {}
  abstract load(id: string): Promise<T | undefined>;
  async get(id: string): Promise<Result<T>> {
    const hit = this.cache.get(id) ?? (await this.load(id));
    if (!hit) return { ok: false, error: new Error(`no ${this.table} ${id}`) };
    return { ok: true, value: hit };
  }
}
export async function handler(req: Request, res: Response): Promise<void> {
  const { email, age = 18, ...rest } = req.body;
  res.json({ email, adult: age >= 18, re: /^\d{3}-\d+$/gi.test(email), rest });
}
```"#;

#[gpui_kit::test]
fn highlighting_a_language_keeps_little_memory(cx: &mut TestAppContext) {
    let (handle, _, model, _) = open(cx, vec![chat(1, ChatStatus::Quiet)]);
    let show = |cx: &mut TestAppContext, markdown: &str| {
        let entries = vec![Entry::Started { agent: "Claude".into(), session: "s1".into() }, prompt("go"), chunk(markdown)];
        apply(cx, handle, &model, ToClient::Transcript { workspace: 1, entries, skipped: 0 });
        for _ in 0..3 {
            cx.update_window(handle, |_, window, cx| window.render_frame(cx)).unwrap();
            cx.run_until_parked();
        }
    };
    show(cx, "```\nwarm up\n```");
    let before = heap();
    show(cx, TYPESCRIPT);
    let kept = heap().saturating_sub(before);
    assert!(kept < 50 << 20, "a TypeScript block kept {} MB", kept >> 20);
}
```

- [ ] **Step 2: Run** `cargo test -p pulpo-desktop highlighting_a_language` and see it fail with a number near 100 MB. If it passes on the current engine, the block was not highlighted in the test: fix the test first (more frames, or advance the clock) until it fails. If it fails with less than 80 MB, make the sample richer so the margin stays wide.
- [ ] **Step 3: Switch the engine** in `vendor/gpui-component/Cargo.toml`: `"regex-fancy"` becomes `"regex-onig"`, and `features = ["syntect-fancy"]` becomes `features = ["syntect-onig"]`.
- [ ] **Step 4: Extend the comment** above `[patch.crates-io]` in the root `Cargo.toml` so nobody drops the vendored copy and loses this: the copy now also selects Oniguruma, because `fancy-regex` keeps about 100 MB per large grammar.
- [ ] **Step 5: Run** `cargo test -p pulpo-desktop highlighting_a_language` and see it pass, then `make test`.
- [ ] **Step 6: Try the kit's own highlighter tests:** `CARGO_TARGET_DIR=target/kit cargo test --manifest-path vendor/gpui-component/Cargo.toml --features syntect highlighter`. If the vendored copy cannot build its tests on its own, say so in the commit body and do not try to fix that.
- [ ] **Step 7: Commit** `git commit -m "Compile highlighting grammars with Oniguruma, which keeps 14 times less memory"`.

### Task A2: A hidden diff does no highlighting

**Finding (read):** `DiffState::set_files` starts highlighting every changed file, both sides, on a background job (`vendor/gpui-component/src/diff/state.rs:638`, `self.ensure_presentation(cx);`). Render does the same when the diff is shown (`vendor/gpui-component/src/diff/mod.rs:578`). The Changes poll calls `set_files` whenever the patch changes, so a Changes tab nobody looks at is highlighted again on every edit an agent makes.

**Files:**
- Modify: `vendor/gpui-component/src/diff/state.rs` (remove the call at line 638)
- Modify: `Cargo.toml` (the same comment as A1: name this second change)
- Test: `vendor/gpui-component/src/diff/state.rs` tests, if the kit's tests build (see A1 Step 6)

- [ ] **Step 1: Write the failing test** in the kit's `diff/state.rs` tests: after `set_files` on a state that was never rendered, no presentation is being prepared (`preparing` is `None`). Skip this step if the kit's tests do not build, and say so in the commit body.
- [ ] **Step 2: Remove** `self.ensure_presentation(cx);` from `set_files`. Keep the `cx.notify()` after it.
- [ ] **Step 3: Run** `cargo test -p pulpo-desktop changes_view` and `make test`.
- [ ] **Step 4: Check by reading** that nothing else relies on `set_files` preparing eagerly: every caller of `ensure_presentation`, and the keyboard line cursor in `state.rs` (`keyboard_select`).
- [ ] **Step 5: Commit** `git commit -m "Highlight a diff when it is shown, not while its tab is hidden"`.

---

## Track B: redraws while an agent works

### Task B1: Indicators tick 30 times a second

**Finding (measured):** while any agent works the window uses 40 to 44% of a core. `Turning`, `Waving` and `Blinking` each call `window.request_animation_frame()` in their render (`spin.rs:35`, `:84`, `:118`). That marks the window dirty on every screen refresh (up to 120 a second on this display), and each time every view except the terminals is rendered, laid out and painted again. In a headless test, a frame started by an indicator cost the same as a forced full redraw.

**Files:**
- Modify: `crates/pulpo-desktop/src/spin.rs` only

**Interfaces:**
- Unchanged: `Spin::new`, `Dots::new`, `Blink::new`, and how the three are drawn from `START.elapsed()`.
- New, private to `spin.rs`: `const TICK: Duration = Duration::from_millis(33);` and one shared beat, so that every indicator on screen is notified at the same instant and several indicators cost one redraw per tick, not one each:

```rust
struct Beat {
    _tick: Task<()>,
}

struct Shared(WeakEntity<Beat>);

impl Global for Shared {}

fn beat(cx: &mut App) -> Entity<Beat> {
    if let Some(beat) = cx.try_global::<Shared>().and_then(|shared| shared.0.upgrade()) {
        return beat;
    }
    let beat = cx.new(|cx| Beat {
        _tick: cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        }),
    });
    cx.set_global(Shared(beat.downgrade()));
    beat
}
```

  Each of `Turning`, `Waving`, `Blinking` keeps an `Entity<Beat>` and observes it (`cx.observe(&beat, |_, _, cx| cx.notify())`) from the `use_keyed_state` init closure, which receives `&mut Context<S>`. When the last indicator leaves the screen its state is dropped, the beat with it, and the timer stops. This is a sketch: adjust names and imports to what `gpui_kit` exports.

- [ ] **Step 1: Replace the test** `keeps_requesting_frames_even_when_motion_is_reduced` with two that fail today:
  - `ticks_on_a_timer_even_when_motion_is_reduced`: a `Host` that counts its renders and draws one `Spin`. After `cx.run_until_parked()`, `window.simulate_next_frame(cx)` returns 0. After `cx.executor().advance_clock(TICK)` and `cx.run_until_parked()`, the host rendered exactly once more. Keep the `assert!(cx.reduce_motion())`.
  - `several_indicators_share_one_tick`: a host with a `Spin`, a `Dots` and a `Blink` still renders exactly once more per `TICK`.
- [ ] **Step 2: Run** `cargo test -p pulpo-desktop spin` and see both fail.
- [ ] **Step 3: Implement** the beat and remove the three `request_animation_frame` calls.
- [ ] **Step 4: Run** `cargo test -p pulpo-desktop spin`, then `make test`.
- [ ] **Step 5: Commit** `git commit -m "Tick the working indicators 30 times a second, not on every screen refresh"`.

After the owner installs: with one agent working, `top` should show the window well under the 40% measured today. Record the number.

### Task B2: Cache the Changes and Files views

**Finding (read and measured):** only terminals are cached (`terminals.rs:12`). Every tick of an indicator re-renders the Changes or Files view in the right panel although nothing in it changed. Both fill their container, so they can be cached the same way. The chat and the composer cannot be cached like this: the indicator lives inside the chat, and the composer sizes itself from its content.

**Files:**
- Modify: `crates/pulpo-desktop/src/shell.rs` (the `content` match in `render`: `changes.into_any_element()` and `files.into_any_element()`)
- Modify: `crates/pulpo-desktop/src/changes_view.rs` (the model observer at line 69)
- Modify: `crates/pulpo-desktop/src/files_view.rs` (the model observer at line 99)
- Test: `crates/pulpo-desktop/src/shell.rs` tests

**What a cached view needs:** GPUI reuses a cached view's last frame unless the view was notified, one of its child views was notified, or the window refreshed (focus change, window activation, theme change). Today both views are re-rendered whenever the shell is, so they may read things in `render` without observing them. Before caching each one:

1. List everything its render path reads that the view does not own: `self.model.read(cx)` (for Changes: `link`, `current`, `current_chat()`, the comments), other entities, and window state such as `window.modifiers()`.
2. Make each of those notify the view. The model observers at `changes_view.rs:69` and `files_view.rs:99` only call `watch` today: add `cx.notify()` there.
3. Check every method the shell calls on the two views (`set_tree`, `focus_first`, `focus_tree`, `focus_filter`, ...) ends in a notify when it changes what is drawn.

- [ ] **Step 1: Write the failing tests** in `shell.rs` tests, one per view. Open the shell on that tab, change the model in a way only that view draws (for Changes, the model losing its `link` puts the view offline; for Files, selecting another workspace shows another tree), call `cx.run_until_parked()` and assert the window shows the new state. Do not call `render_frame` after the change. Write them against the cached version first (Step 2), see them fail, then fix the observers.
- [ ] **Step 2: Cache both views** in the `content` match: `changes.cached(StyleRefinement::default().size_full()).into_any_element()`, the same for `files`, as `terminals::pane` does.
- [ ] **Step 3: Run** the two tests and see them fail because the cached views are stale.
- [ ] **Step 4: Add the notifies** from the list above until both pass.
- [ ] **Step 5: Run** `make test`.
- [ ] **Step 6: Commit** `git commit -m "Cache the Changes and Files views so an indicator's tick does not redraw them"`.

---

## Track C: git polling

### Task C1: Start git by its full path

**Finding (measured):** `Command::new("git")` with `.env("PATH", ...)` makes the Rust standard library start the process with `fork`, because a bare name must be looked up on the new PATH. From the window, whose heap is large, that costs 5.8 ms per start against 1.9 ms with an absolute path, and the allocator is locked during the fork. The Changes poll does this 6 to 9 times every 2 seconds.

**Files:**
- Modify: `crates/pulpo-server/src/scripts.rs` (new `program`)
- Modify: `crates/pulpo-server/src/changes.rs:25`, `crates/pulpo-server/src/git.rs:5`

**Interfaces:**
- Produces: `pub fn program(name: &str) -> PathBuf` in `scripts.rs`: the first executable file called `name` in the folders of `path()`, or `name` itself when there is none. It is looked up on every call (a few `stat` calls), so it follows a PATH captured later.
- `changes::run` and `git::git` call `Command::new(crate::scripts::program("git"))` and keep `.env("PATH", crate::scripts::path())`.
- Leave `worktree.rs:480` (it uses `pre_exec`, which forks anyway) and `pulls.rs:93` (the server's heap is small).

- [ ] **Step 1: Write the failing test** in `scripts.rs` tests: `program("sh")` is absolute and exists; `program("no-such-program-here")` is the bare name.
- [ ] **Step 2: Run** `cargo test -p pulpo-server scripts::` and see it fail to compile.
- [ ] **Step 3: Implement** `program` and use it in the two call sites.
- [ ] **Step 4: Run** `cargo test -p pulpo-server`, then `make test`.
- [ ] **Step 5: Commit** `git commit -m "Start git by its full path so the window spawns it without forking"`.

### Task C2: One base per poll, and no parse of an unchanged patch

**Finding (read):** `changes::patch` and `changes::commits` each call `base(root)` (`changes.rs:73` and `:51`), and one `base` is 2 or 3 git processes. `ChangesView::poll` parses and sorts the whole patch in the background (`changes_view.rs:171`) before `show` finds out it is the same text as last time (`changes_view.rs:218`). `patch` and `commits` have one caller, `changes_view.rs:168`.

**Files:**
- Modify: `crates/pulpo-server/src/changes.rs` (`patch`, `commits`)
- Modify: `crates/pulpo-desktop/src/changes_view.rs` (`poll`, `show`)

**Interfaces:**
- `pub fn patch(root: &Path, base: &str) -> String` and `pub fn commits(root: &Path, base: &str) -> Vec<Commit>`: the caller computes `changes::base(root)` once per poll and passes it to both.
- In `poll`, the background closure learns whether the patch text equals the one shown last (keep a hash of the shown patch beside `self.patch`, and pass it in) and skips `parse` and the sort when it does. `show` keeps its early return.

- [ ] **Step 1: Update the tests** in `changes.rs` that call `patch` and `commits` to pass `&base(&dir)`. No new test: the result is the same text, with fewer processes.
- [ ] **Step 2: Implement** both changes.
- [ ] **Step 3: Run** `cargo test -p pulpo-server changes::`, `cargo test -p pulpo-desktop changes_view`, then `make test`.
- [ ] **Step 4: Measure** one poll before and after on this repository with a throwaway `#[test]` that times ten rounds of `base` + `patch` + `commits` (97 to 126 ms per poll before). Do not commit the timing test.
- [ ] **Step 5: Commit** `git commit -m "Ask git for the base once per Changes poll and skip parsing an unchanged patch"`.

### Task C3: Reuse the diff of an untracked file that did not change

**Finding (read):** `changes::patch` runs one `git diff --no-index` per untracked file on every poll (`changes.rs:75`). An agent that created 200 files costs 200 git processes every 2 seconds until they are committed.

**Files:**
- Modify: `crates/pulpo-server/src/changes.rs` (`patch`)
- Modify: `crates/pulpo-desktop/src/changes_view.rs` (`poll` keeps the cache between ticks)

**Interfaces:**
- Produces: `#[derive(Default)] pub struct Untracked(HashMap<String, ((Option<SystemTime>, u64), String)>);` in `changes.rs`: per path, the file's modification time and length, and the diff section git printed for it.
- `pub fn patch(root: &Path, base: &str, untracked: &mut Untracked) -> String`: for each path `git ls-files --others` lists, reuse the stored section when the stamp is the same, else run git and store it. Drop entries for paths no longer listed.
- `ChangesView::poll` owns one `Untracked` per root and moves it into and out of the background closure on each tick. A new root starts with an empty one.

- [ ] **Step 1: Write the failing test** in `changes.rs` tests, with the existing `repo` helper: an untracked file appears in `patch`; replace its stored section with a marker and call `patch` again: the marker is in the result (the section was reused); rewrite the file with a different length: the marker is gone and the new text is there; delete the file: its entry is gone.
- [ ] **Step 2: Run** `cargo test -p pulpo-server changes::` and see it fail to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test -p pulpo-server changes::`, `cargo test -p pulpo-desktop changes_view`, then `make test`.
- [ ] **Step 5: Commit** `git commit -m "Reuse the diff of an untracked file until the file changes"`.

### Task C4: Pause the Changes and branch polls while the window is inactive

**Finding (read and measured):** the Changes poll (2 s, `changes_view.rs:22`) and the branch poll (3 s, `shell.rs:29`) run whether or not Pulpo is the active window. Together they cost about 5% of a core around the clock.

**Files:**
- Modify: `crates/pulpo-desktop/src/changes_view.rs` (`new`, `poll`)
- Modify: `crates/pulpo-desktop/src/shell.rs` (`watch_branch`, `render`)

**Interfaces:**
- `ChangesView::new` already has the window: register `cx.observe_window_activation(window, ...)`. Inactive: drop `self._poll`. Active: call `self.poll(cx)`, which polls at once and then every `CHANGES_POLL`.
- `Shell::new` has no window. GPUI refreshes the window when it becomes active or inactive, so `Shell::render` runs: keep the last `window.is_window_active()` in the shell and, when it changes, stop the branch poll or start it again (starting it polls at once). `watch_branch` must not start a poll while inactive.
- The first poll after a pause goes through the same `follow` and `show` as any other, so comments follow their lines.

- [ ] **Step 1: Write the failing tests:**
  - in `changes_view.rs` tests, with a real repository as the existing poll tests use: deactivate the window (`VisualTestContext::deactivate_window`), change a file, advance the clock by several `CHANGES_POLL`: the view still shows the old patch. Activate the window: the new patch shows without advancing the clock by a full interval.
  - in `shell.rs` tests: the same for the branch chip after `git checkout -b`.
- [ ] **Step 2: Run** them and see them fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `make test`.
- [ ] **Step 5: Commit** `git commit -m "Stop asking git while the window is in the background, and ask once when it comes back"`.

---

## Track D: Files polling

### Task D1: The Files poll lists only the root and the folders expanded now

**Finding (read):** the poll lists `f.loaded.keys().chain(&f.expanded)` plus the root every 2 seconds (`files_view.rs:343`). Collapsing a folder removes it from `expanded` but not from `loaded` (`files_view.rs:403`), so a folder opened once, say `node_modules`, is listed forever. Each listing builds a new ignore walker (`files.rs:53`), which reads the gitignore rules of the folder and of every parent again.

**Files:**
- Modify: `crates/pulpo-desktop/src/files_view.rs` (`poll`, `toggle`)

**Interfaces:**
- The poll lists the root and `f.expanded` only.
- `TreeEvent::Expanded` always starts the poll again, so a folder that was collapsed for a while is listed at once when it is opened, and its old `loaded` entry shows only until that listing arrives.

- [ ] **Step 1: Write the failing test** in `files_view.rs` tests, with the helpers the existing poll tests use (`cx.executor().advance_clock(FILES_POLL)`): expand a folder, collapse it, add a file inside it on disk, advance by `FILES_POLL`: the folder's `loaded` entry is unchanged. Expand it again and let the poll run: the new file is in the tree.
- [ ] **Step 2: Run** `cargo test -p pulpo-desktop files_view` and see it fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `make test`.
- [ ] **Step 5: Commit** `git commit -m "List only the folders that are open in the Files poll"`.

### Task D2: Pause the Files poll while the window is inactive

**Finding (read):** same as C4, for the poll in `files_view.rs` (2 s, `files_view.rs:28`). It also checks the open file on disk, which can wait until the owner is back.

**Files:**
- Modify: `crates/pulpo-desktop/src/files_view.rs` (`new`, where the poll is started)

**Interfaces:**
- `FilesView::new` already has the window: `cx.observe_window_activation(window, ...)`. Inactive: `self._poll = None`. Active: start the poll for the shown folder, which lists at once.
- An unsaved edit is not touched by a pause. A file that changed on disk during the pause is picked up by the first poll after it, through the same `follow` as today.

- [ ] **Step 1: Write the failing test** in `files_view.rs` tests: deactivate the window, add a file in the root on disk, advance by several `FILES_POLL`: the tree is unchanged. Activate: the file is in the tree.
- [ ] **Step 2: Run** `cargo test -p pulpo-desktop files_view` and see it fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `make test`.
- [ ] **Step 5: Commit** `git commit -m "Stop listing files while the window is in the background"`.

---

## Track E: chat data

### Task E1: Save tool calls without their raw fields

**Finding (measured):** `_meta`, `rawInput` and `rawOutput` of tool calls are 5.9 MB of the 10.6 MB of saved chats, and of everything sent to the window. Nothing in either crate reads them (`grep -rn "raw_output\|raw_input\|\.meta" crates` finds no use).

**Files:**
- Modify: `crates/pulpo-server/src/chat.rs` (where updates are emitted, line 175, and where a permission request becomes an `Entry::Permission`)

**Interfaces:**
- A private `fn slim(update: &mut acp::SessionUpdate)` in `chat.rs`: for `SessionUpdate::ToolCall`, set `raw_input`, `raw_output` and `meta` to `None`; for `SessionUpdate::ToolCallUpdate`, set `fields.raw_input`, `fields.raw_output` and `meta` to `None`. Call it before `emit(ChatEvent::Entry(Entry::Update { update }))`.
- The `acp::ToolCallUpdate` inside `Entry::Permission` gets the same treatment (the prompt only shows its title).
- Entries already on disk are left as they are.

- [ ] **Step 1: Write the failing test** in `chat.rs` tests: build a `tool_call` and a `tool_call_update` from JSON that carries `rawInput`, `rawOutput` and `_meta`, pass them through `slim`, serialize: none of the three keys is left, and `title`, `status` and `content` are.
- [ ] **Step 2: Run** `cargo test -p pulpo-server chat::` and see it fail to compile.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `make test` (the chat integration tests in `crates/pulpo-desktop/tests/chat.rs` cover tool calls end to end).
- [ ] **Step 5: Commit** `git commit -m "Save and send tool calls without the raw fields nothing reads"`.

### Task E2: Read only the last session of a saved chat

**Finding (measured):** `Chats::transcript` (`chats.rs:398`) reads and parses the whole `transcript.jsonl`, drops everything before the last `Started`, then serializes every kept entry again only to count bytes (`chats.rs:408`). The file keeps every session since the workspace was made. For a 5 MB file this takes 17 ms on the server's only loop, during which no terminal is served, and one such file here was parsed in full to show a session of one line.

**Files:**
- Modify: `crates/pulpo-server/src/transcript.rs` (new `tail`)
- Modify: `crates/pulpo-server/src/chats.rs` (`transcript`)

**Interfaces:**
- Produces: `pub fn tail(file: &Path, max_bytes: usize) -> io::Result<(Vec<Entry>, usize)>` in `transcript.rs`: the entries of the last session that fit `max_bytes`, newest kept, and how many older entries of that session were left out. It finds the last line that starts with `{"type":"started"` in the raw bytes (the tag is written first, and a newline inside a JSON string is always escaped), budgets by line length, and parses only the lines it keeps. A torn last line is skipped as `load` does.
- `Chats::transcript` becomes a call to `tail(..., TRANSCRIPT_BYTES)`. Keep `load` if anything else still uses it, else remove it with its tests moved to `tail`.

- [ ] **Step 1: Write the failing tests** in `transcript.rs` tests: two sessions in one file, `tail` returns only the second, starting with its `Started`; an unreadable line in the first session does not matter; with a small `max_bytes` the newest entries are kept and the count of the rest is returned; a torn last line is skipped; a missing file is empty.
- [ ] **Step 2: Run** `cargo test -p pulpo-server transcript::` and see them fail to compile.
- [ ] **Step 3: Implement** `tail` and use it in `Chats::transcript`.
- [ ] **Step 4: Run** `cargo test -p pulpo-server`, then `make test`.
- [ ] **Step 5: Commit** `git commit -m "Read only the last session when a chat is opened"`.

### Task E3: Release chat images, and check a dropped file's size before reading it

**Finding (read):** a pasted image is decoded at full size for a 64 px thumbnail (`chat_view.rs:181`) and GPUI keeps the decoded pixels until `remove_asset` is called, which Pulpo never does (gpui-pre `app.rs:3246`). A Retina screenshot is 20 MB or more once decoded, and it stays after the chat is switched. `composer.rs:192` reads a dropped file in full before the 5 MB check at `:197`.

**Files:**
- Modify: `crates/pulpo-desktop/src/chat_view.rs` (where `Row::Images` rows are replaced: `apply` with `Change::Reset`)
- Modify: `crates/pulpo-desktop/src/composer.rs` (the drop handler, and where an attachment leaves the composer)

**Interfaces:**
- When rows are replaced, each image the old rows held is removed from GPUI's asset cache. The same when an attachment is removed from the composer or sent.
- The drop handler checks `metadata().len()` against the limit before reading the file.

- [ ] **Step 1: Find the API** this GPUI build offers to drop a decoded image (`remove_asset` in gpui-pre `app.rs`, and what `img(Arc<Image>)` registers).
- [ ] **Step 2: Write the failing test** in `composer.rs` tests: dropping a file larger than the limit is refused without reading it (a file made with `set_len`, so nothing that large is written).
- [ ] **Step 3: Implement** both parts.
- [ ] **Step 4: Run** `make test`.
- [ ] **Step 5: Commit** `git commit -m "Free a chat's decoded images when its rows go, and refuse a large dropped file before reading it"`.

### Task E4: Find what makes streaming slow down (no product code)

**Finding (measured, headless):** the cost of one streamed chunk rises with the size of the message being written: about 2 ms early in a message, 4.3 ms on average over a 1,500 chunk message of 65 KB, and 17.7 ms on average (48 ms at worst) when the same text is one single paragraph. A long code block is also highlighted again in full on every chunk (read, gpui-base `text/state.rs:1452`, and `highlighted_styles` in `text/node.rs`). Which step grows was not found.

**Files:**
- Create, then delete before finishing: a temporary `#[cfg(test)]` probe module in `crates/pulpo-desktop/src/`
- Modify: this plan (append the result)

- [ ] **Step 1: Write a temporary probe** that opens the chat headless (as the `chat_view.rs` tests do) and streams three long messages with `ToClient::ChatEntry`, timing each chunk: one 300 line code block, one long prose message of many paragraphs, one single long paragraph.
- [ ] **Step 2: Find the step that grows** with `sample <pid of the test binary> 5` while the probe loops (a test process can be sampled with full symbols): the markdown parse (`set_text`), the highlight, or the layout of the row (`remeasure_items` in `ChatView::apply`).
- [ ] **Step 3: Write the result** at the end of this plan as a new task: the numbers, the step, and the smallest fix (in Pulpo if possible, else in the vendored kit).
- [ ] **Step 4: Delete the probe**, check `git status` shows only this plan, and commit `git commit -m "Record what slows streaming down in the performance plan"`.

---

## Track F: processes and build

### Task F1: Start the Claude adapter without leaving npx behind

**Finding (measured):** the default agent is `npx -y @agentclientprotocol/claude-agent-acp` (`agents.rs:12`). `npx` stays alive as the adapter's parent and holds 44 MB per agent for nothing. `npx -y -p @agentclientprotocol/claude-agent-acp -c 'command -v claude-agent-acp'` prints the adapter's own path in the npx cache (0.9 s here, and it installs on first use like plain `npx`), and `sh` can `exec` that path, so the adapter becomes the agent process itself. Checked on this Mac with the command below: the process ends up as `node .../claude-agent-acp` with no `npm exec` parent, and it exits when its stdin closes.

**Files:**
- Modify: `crates/pulpo-server/src/agents.rs` (`DEFAULTS` and its test)

**Interfaces:**
- The Claude entry of `DEFAULTS` becomes:

```toml
[[agent]]
name = "Claude"
# Runs the adapter itself: under plain npx, npm stays as its parent and holds about 44 MB.
command = "sh"
args = ["-c", "exec \"$(npx -y -p @agentclientprotocol/claude-agent-acp -c 'command -v claude-agent-acp')\""]
resume = ["claude", "--resume", "{session}"]
```

- The commented Codex and Gemini entries stay as they are.
- `DEFAULTS` is only written when `agents.toml` does not exist. The owner's own file needs the same two lines by hand: say so in the commit body and in the hand-off.

- [ ] **Step 1: Extend the test** `writes_the_defaults_on_first_load`: the Claude agent's command is `sh` and its args parse to two strings, the second containing `exec` and the package name.
- [ ] **Step 2: Run** `cargo test -p pulpo-server agents::` and see it fail.
- [ ] **Step 3: Change `DEFAULTS`.**
- [ ] **Step 4: Run** `make test`, then the real agent check in a sandbox with a fresh config: `cargo test -p pulpo-desktop --test real_claude -- --ignored --nocapture`. While it runs, `pgrep -fl 'npm exec'` shows no process for that agent, and the adapter is the leader of the agent's process group.
- [ ] **Step 5: Commit** `git commit -m "Run the Claude adapter itself so no npx process stays behind each agent"`.

### Task F2: Say how to stop a sandbox's server

**Finding (measured):** eight `pulpo-desktop serve` processes from sandboxes of earlier agent sessions (`$TMPDIR/pc`, `pk2`, `pu`) were still running after up to 23 hours. A sandboxed Pulpo starts its own server, and a server with a chat or a terminal never goes idle. The integration tests are not the cause: they stop their servers (`tests/common/mod.rs:124`, `KillOnPanic`).

**Files:**
- Modify: `AGENTS.md`

- [ ] **Step 1: Add a short section** to `AGENTS.md`, after "Before you finish": a sandboxed Pulpo (its own `XDG_STATE_HOME` and `XDG_CONFIG_HOME`) starts its own server, which outlives the window. Start it with `PULPO_DESKTOP_SERVER_IDLE_SECS=5`, and before you finish stop it: its pid is on the last `server started, pid` or `server upgraded, pid` line of `<XDG_STATE_HOME>/pulpo-desktop/server/log`. Check with `pgrep -fl 'pulpo-desktop serve'` that none of yours is left. The server under `/Applications` is the owner's: never stop it.
- [ ] **Step 2: Commit** `git commit -m "Tell agents to stop the server of a sandbox they started"`.

The owner's own step, once: look at the leftovers with `pgrep -fl '/T/+p[a-z0-9]+/pulpo-desktop serve'` and stop them with `pkill -f '/T/+p[a-z0-9]+/pulpo-desktop serve'`. The pattern does not match the server in `/Applications`.

### Task F3: Try a tuned release profile, keep it only if it pays

**Finding (not measured):** `Cargo.toml` has no `[profile.release]`, so the app is built with 16 codegen units and no link-time optimization. The binary is 42 MB.

**Files:**
- Modify: `Cargo.toml`

**Interfaces:**
- Candidate:

```toml
[profile.release]
lto = "thin"
codegen-units = 1
```

- Do not strip symbols: `sample` needs the function names to profile the installed app. Do not set `panic = "abort"`: the server relies on unwinding to end a workspace creation that panicked (`server.rs:83`).

- [ ] **Step 1: Measure before:** `make bundle` time from a clean `target/release`, and the size of `target/release/pulpo-desktop`.
- [ ] **Step 2: Add the profile and measure again.** Also time the same headless test before and after with `cargo test --release -p pulpo-desktop <one heavy test>`.
- [ ] **Step 3: Keep the change only if** the binary is at least 10% smaller or the test at least 10% faster. Otherwise revert and note the numbers at the end of this plan.
- [ ] **Step 4: Run** `make test`, then commit `git commit -m "Build releases with thin LTO and one codegen unit"` with the numbers in the body, or commit only the note.

### Task F4: One String per run in a screen frame, not one per cell

**Finding (read):** `screen::screen` builds a `String` for every cell of every changed line (`screen.rs:132` to `:141`) and then appends it to the run. A full 50 x 200 redraw is about 10,000 small allocations. The cost is small (a full frame encodes in under 0.1 ms), so this is last.

**Files:**
- Modify: `crates/pulpo-server/src/screen.rs` (the cell loop in `screen`)

**Interfaces:**
- Compute the cell's `char` and its zero-width extras, then push them onto the current run's `text`, or onto a new run's. The frames are byte for byte the same.

- [ ] **Step 1: Implement.** No new test: the existing `screen.rs` tests compare whole frames.
- [ ] **Step 2: Run** `cargo test -p pulpo-server screen::`, then `make test`.
- [ ] **Step 3: Commit** `git commit -m "Build a screen frame's runs without a String per cell"`.

---

## Track G: GPU memory

### Task G1: Cap GPUI's pool of per-frame draw buffers

**Finding (measured):** 46 of the window's 59 MB of GPU memory are 22 buffers of exactly 2 MiB. That is the size of the instance buffer GPUI fills with draw data for each frame (`buffer_size: 2 * 1024 * 1024`, gpui-pre-apple 0.3.14 `src/metal_renderer.rs:64`). Each frame takes one from a pool and gives it back when the GPU has finished, and `release` (`:109`) keeps every buffer ever made, so the pool only grows. Normal drawing needs 2 or 3, and a fresh window had about 8 MB of GPU memory in total. Glyph and icon atlases are only about 10 MB. The likely cause of the growth is a window resize, where each step draws a frame at once outside the display link (`vendor/gpui-pre-macos/src/window.rs:3548`). This was not reproduced.

**Files:**
- Create: `vendor/gpui-pre-apple/`, a copy of gpui-pre-apple 0.3.14 from `~/.cargo/registry/src/*/gpui-pre-apple-0.3.14`: `Cargo.toml`, `Cargo.toml.orig`, `LICENSE-APACHE`, `build.rs`, `src/` and `vendor/`. Leave out `.cargo-ok` and its `Cargo.lock`, as `vendor/gpui-pre-macos` does.
- Modify: `vendor/gpui-pre-apple/src/metal_renderer.rs` (`InstanceBufferPool::release`, and one test)
- Modify: `Cargo.toml` (`[patch.crates-io]`, with a comment like the two above it: what the copy changes, and when to drop it)
- Modify: `Cargo.lock` (cargo updates it)

**Interfaces:**
- `release` keeps a returned buffer only while fewer than 3 are waiting in the pool. Otherwise the buffer is dropped, which frees it. Buffers in flight are not counted, so a burst still gets every buffer it needs and the extra ones go away afterwards.
- Nothing else in the copy changes. The first commit is the untouched copy and the second is the change, so the difference from upstream stays readable.

- [ ] **Step 1: Vendor the crate unchanged.** Copy it, add `gpui-pre-apple = { path = "vendor/gpui-pre-apple" }` and its comment to `[patch.crates-io]`, run `cargo build -p pulpo-desktop` and `make test`. Commit `git commit -m "Vendor gpui's Apple layer unchanged, to cap its draw buffer pool next"`.
- [ ] **Step 2: Write the failing test** in the copy's `metal_renderer.rs` tests, next to `render_to_image_rejects_zero_sized_layer`, which already builds a real renderer: take 8 buffers from the renderer's pool with `acquire`, give all 8 back with `release`, and the pool holds 3.
- [ ] **Step 3: Run** `CARGO_TARGET_DIR=target/apple cargo test --manifest-path vendor/gpui-pre-apple/Cargo.toml instance_buffer` (name the test so this filter matches) and see it fail with 8. If the copy cannot build its tests on its own, say so in the commit body, keep the test in the file, and rely on Step 6.
- [ ] **Step 4: Implement** the cap in `release`.
- [ ] **Step 5: Run** the test, then `make test` and `make bundle` (the crate's `build.rs` must still build its shaders).
- [ ] **Step 6: Commit** `git commit -m "Keep at most three idle draw buffers in gpui's pool"`.

The owner's check after installing. This counts the 2 MiB GPU buffers of the window:

```sh
footprint -v $(pgrep -f 'Pulpo.app/Contents/MacOS/pulpo-desktop$') | awk '$5 == 128 && /graphics/' | wc -l
```

It printed 22 on the build of 28 November. With the cap it stays small (the 3 kept, plus the few in use), also after dragging the window's edge for a few seconds. If the count does not rise on the old build while resizing either, the trigger is something else: write what you saw at the end of this plan.

---

## After everything is merged

- [ ] The owner runs `make install`, edits `~/.config/pulpo-desktop/agents.toml` as in F1, and stops the leftover servers as in F2.
- [ ] Measure again after a working day with the commands in "How to measure", and put the numbers beside the baseline table at the top: window memory and heap, GPU memory and the buffer count from G1, CPU with one agent working, CPU with the window in the background.

## Later: needs its own design before it is a task

- **A file system watcher in place of the polls.** `notify` 8.2 is already in `Cargo.lock` with its FSEvents backend (through the kit), so no new download. One watcher per shown workspace would replace the Changes, Files and branch polls. Open questions: which paths to ignore, how to debounce an agent writing many files, what happens on network or very large trees.
- **Indicators as GPUI scene animations.** `svg().with_timed_transformation` moves a sprite without rebuilding the scene, so a tick would cost no layout and no paint. It is off because `theme.rs:102` forces reduced motion and gpui-pre honors it in `elements/svg.rs`. It needs either an exemption in gpui-pre or another way to keep the kit's own animations off.
- **The message list as its own cached view.** It would help while the dots show and no tool runs. A running tool row has its own spinner inside the list, which would make the list dirty again on each tick, so the gain is limited to waiting and thinking states.
- **The five frame buffers (116 MB at this window size).** Measured with a small standalone Metal program: a layer driven by a `CAMetalDisplayLink` gets 5 drawables whatever `maximumDrawableCount` (2 or 3) and `preferredFrameLatency` (1 or 2) are set to, and it keeps them while the link is paused. Without the display link the layer gets exactly what it asks for (3 gave 3, 2 gave 2). So asking GPUI for fewer buffers changes nothing. GPUI uses the display link on macOS 14 and later and still has the older CVDisplayLink path, chosen at `vendor/gpui-pre-macos/src/window.rs:1161`, in the copy we already vendor. One line there would take the window from 5 buffers to 3, which is 46 MB less here. The price (read, not measured): the older path wakes the window on every screen refresh while it is visible, where the display link pauses when nothing changes, and frames may be paced differently. Before this is a task it needs the owner's eyes on scrolling, typing and resizing, and a reading of the idle CPU.
- **The diff's context.** `--unified=1000000` (`changes.rs:64`) puts every changed file in the patch in full so the diff can expand its context. A smaller context would change how expanding works.

## Not planned, with the reason

- **The server's 250 ms tick** reads `workspaces.json` twice (`server.rs:726`, `:1080`). The whole server uses 0.1 to 0.2% of a core.
- **Capturing the login environment off the server's start path** (`server.rs:249`). The login shell takes 0.33 s on this Mac, and everything the server starts first (terminals to reopen, chats) needs that environment anyway.
- **A binary format for screen frames.** A frame encodes in 8 to 91 µs and decodes in 11 to 221 µs.
- **Copies made on each render** (`chat_view.rs:503`, `composer.rs:509` and `:365`, `sidebar.rs:136` and `:252`). They were under 1% of a redraw in the profile, and B1 makes redraws four times rarer.
- **The pull request poll** (30 s, one `gh api graphql` per ready workspace). Its cadence was the owner's choice.
- **Also seen while reading, not measured:** the commit list has no cap (`changes.rs:55`), search hits are not virtualized (`files_view.rs:904`), the `?` search reads files one after the other (`files.rs:148`), and typing in the Files editor compares the whole text with the saved copy on each key (`files_view.rs:233`). Promote any of these to a task if they show up in use.

---

## Track E, continued: what slows streaming down

### Task E5: Make a streamed chunk cost the same late in a message as early

**Finding (measured, headless, from E4):** a temporary probe streamed three messages in 43 character chunks through `ToClient::ChatEntry`, each chunk drawn once, in a debug build (the kit and gpui at `opt-level = 3`, as `make test` builds them). Per chunk:

| Message | Chunks | First tenth | Last tenth | Average | Worst |
|---|---|---|---|---|---|
| One 300 line Rust code block, 15 KB | 370 | 4.1 ms | 41 ms | 22 ms | 43 ms |
| Prose, a paragraph every 4 sentences, 63 KB | 1,522 | 1.0 ms | 8.3 ms | 4.7 ms | 10 ms |
| The same text as one paragraph, 63 KB | 1,510 | 2.6 ms | 138 ms | 56 ms | 152 ms |

The markdown parse is not the step that grows: the kit already appends a chunk to its parse (`TextViewState::set_text` calls `push_str` when the new text extends the old). `sample` of the test process late in each message found two other steps:

1. **One long paragraph: the selectable text's line boxes, at paint.** 2,483 of about 2,600 main thread samples were in `LineLayout::x_for_index` (gpui-pre `text_system/line_layout.rs:109`), called by `Inline::text_line_bounds` (gpui-base 0.11 `text/inline.rs:1072`) from `Inline::paint` (`:1368`), which runs only for selectable text, as the chat's is. `text_line_bounds` calls `x_for_index` twice per wrapped row, and `x_for_index` scans the line's glyphs from the start each time, so a paragraph costs rows times glyphs on every paint.
2. **A code block: highlighting it whole again.** Most samples were in syntect's `ParseState::parse_line`, through `CodeBlock::highlighted_styles` (gpui-base `text/node.rs:2625`) and the vendored kit's `component_code_block_highlighter` (`vendor/gpui-component/src/text/mod.rs:131`). The kit caches a block's styles until the block changes, which a streamed block does on every chunk, so each chunk highlights every line of the block again. A redraw without new text (an indicator's tick) hits the cache and costs nothing here.

The prose message grows too, but only linearly: every paragraph is painted again on each chunk.

**Smallest fixes:**

1. In `text_line_bounds`, take each row's start and end x from the wrap boundary glyphs it already indexes (`layout.runs[b.run_ix].glyphs[b.glyph_ix].position.x`, and `layout.width` for the last row) instead of calling `x_for_index`. That makes it linear in rows. gpui-base is not vendored: this needs a fourth vendored crate (`vendor/gpui-base`, with the same kind of `[patch.crates-io]` comment), or a fix upstream. Report it upstream either way.
2. In the vendored kit's code block highlighter, keep the syntect parse and highlight state after each line of the last block highlighted per language, and when the new code starts with the same complete lines, resume from the last of them. Lines already highlighted keep their styles. This stays inside `vendor/gpui-component`.

- [ ] **Step 1:** add a probe like E4's as a kept test: stream a 300 line code block and assert the last tenth of chunks costs at most three times the first tenth. See it fail (today about ten times).
- [ ] **Step 2:** implement fix 2 and see the test pass. Check that highlight colors are unchanged in a finished block.
- [ ] **Step 3:** decide with the owner whether fix 1 is worth a fourth vendored crate; if yes, vendor gpui-base unchanged in one commit, then fix `text_line_bounds` with the same kind of test for one long paragraph.
- [ ] **Step 4:** run `make test`, then commit each fix on its own.
