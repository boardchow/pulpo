# Slice 6: Notifications and the PR watcher Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Native macOS notifications when an agent waits for permission or finishes a turn (first, as the owner asked), then a PR watcher in the server that shows each workspace's pull request (state, review, CI, unresolved comments) in the sidebar and the title bar, sends new feedback from trusted authors to the agent, and notifies on a new comment, a failing check, an approval or a merge.

**Architecture:** Notifications are app-only: GPUI already posts `UNUserNotificationCenter` notifications (`App::show_system_notification`, `on_system_notification_response`, a no-op outside the bundle) and its test platform records them. `Model` compares each new `Chats` (and later `Pulls`) list with the previous one and posts on a transition, only while the window isn't active, at most once per workspace every 10 s, tagged `workspace-<id>` so a click selects that workspace. The PR watcher is a new server module `pulls.rs`: pure parsing of one `gh api graphql` answer into a `Pull` (what the UI shows plus the deliverable items), and a worker thread that polls due workspaces one at a time and hands results to the main loop as `Event::Pull`. The main loop keeps the latest `PullInfo` per workspace, broadcasts `ToClient::Pulls`, and delivers new items as one prompt through `Chats::request(ToServer::Prompt { .. })`, which already queues behind a running turn. Delivered item ids and the per-workspace toggle persist in `pulls.json` in the state folder.

**Tech Stack:** Rust 2024, gpui-kit 0.11 (`SystemNotification`, `TestAppContext::shown_system_notifications`, `simulate_system_notification_response`, `VisualTestContext::deactivate_window`), the `gh` CLI (`gh api graphql`, `gh run view --log-failed`), Lucide icons already in gpui-kit-assets (`GitPullRequest`, `GitPullRequestDraft`, `GitMerge`, `GitPullRequestClosed`). No new crates.

**Spec:** `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`: Notifications; PR watcher; Status; Persistence.

## Global Constraints

- Never depend on gpui directly: `use gpui_kit::*`. No new crates.
- One UI text size, `theme::text()` (13px); one icon size, `theme::icon_size()` (16px); Pulpo Dark colors from `theme.rs`. No animations, no dimming overlays. Clickable things show a pointer and, when they have a shortcut, show it with `tooltip_with_action`.
- Pulpo's words: project, workspace, terminal, files, changes, pull request. Never the em dash, in code, UI text, docs or commits.
- `gh` runs with `crate::scripts::path()` as `PATH` and `GH_PROMPT_DISABLED=1`, after `scripts::capture_login_env()` (an app opened from Finder has launchd's bare PATH), as `git::pull_request` does today.
- Nothing from a stranger reaches the agent: only authors whose association is `OWNER`, `MEMBER` or `COLLABORATOR`, or bots, and never the viewer's own comments.
- AGENTS.md rules: smallest complete change, zero comments by default, `shortcut:` notes for known limits, `make test` passes.

## Decisions this plan makes (the owner reviews these)

- Agent notifications: "Waiting for you" when a chat turns `Waiting`, "Finished" when it turns `ToRead`. A turn that ends with another prompt queued goes straight back to `Working` and does not notify. Title: the workspace label (with `project / ` in front when there are several projects, like the title bar); body: `<Agent> is waiting for your permission` or `<Agent> finished`. The first list after the app starts or reconnects never notifies.
- A click on a notification selects its workspace and brings the window forward. One tag per workspace, so a newer notification replaces the older one in Notification Center.
- The toggle does not stop polling: off means nothing is sent to the agent; the badge, title bar and notifications keep updating. Its menu item, "Send pull request feedback to the agent", shows a check when on and only appears when the workspace has a pull request.
- All new items found in one poll go to the agent as one message, not one message each, so a review with ten comments is one turn.
- The first time a workspace's pull request is seen (no record in `pulls.json`), everything already on it is marked delivered without sending: installing this build never floods agents with old reviews. A PR the agent opens is seen within one poll, before anyone comments.
- Cadence: every 30 s; after 10 polls with nothing changed, every 2 minutes; on an error, doubling up to 5 minutes. The end of a turn (the agent may have just pushed or opened a PR) and a branch change poll that workspace at once. A merged or closed PR is polled no more until the branch changes.
- The sidebar badge is one 16px icon after the label: the pull request's state picks the glyph (open, draft, merged, closed), and its color says what needs the owner: danger when checks fail, attention (pink) when changes are requested, success when approved and passing, accent when merged, muted otherwise. Its tooltip spells it out: `#12 open, approved, checks passing, 2 unresolved comments`.
- The title bar, after the branch chip, shows the same icon and `#12` in a chip like the branch's, then the parts that apply in muted text (`Approved`, `Changes requested`, `Checks failing`, `Checks pending`, `2 unresolved`); a click opens the pull request. The panel's GitHub button stays and reads the server's info.
- PR notifications: `#12 has a new comment`, `#12 has a failing check`, `#12 was approved`, `#12 was merged`, from the change between two `Pulls` lists, sharing the 10 s per-workspace limit with agent notifications.

## Review Focus

1. A comment from an outsider (association `NONE`, `CONTRIBUTOR`, `FIRST_TIMER`...) or from the viewer is never in a delivered message, but is counted. (Task 2 `only_trusted_authors_are_delivered`.)
2. Nothing is delivered twice: across polls, across a server upgrade and a restart (`pulls.json`), and nothing old is delivered the first time a PR is seen. (Task 2 `items_are_new_once`; Task 3 `delivers_new_feedback_once_across_restarts`.)
3. A delivery to a chat that can't take it (failed agent, read-only session, no chat) is not marked delivered and is retried on the next poll. (Task 3 `holds_feedback_until_the_chat_can_take_it`.)
4. Notifications never fire while the window is active, never on the first list after start or reconnect, and at most once per workspace every 10 s. (Task 1 `notifies_only_when_away_once_per_ten_seconds`.)
5. `gh` missing, logged out, or the repo without a GitHub remote: the workspace simply shows no pull request, the error backs off, nothing panics or blocks the main loop (gh runs on the worker thread only). (Task 3 `a_failing_gh_shows_no_pull_request_and_backs_off`.)

---

## File structure

| File | Responsibility |
|---|---|
| `crates/pulpo-desktop/src/model.rs` | notification on chat and pull request transitions, the 10 s limit, `pulls` from the server |
| `crates/pulpo-desktop/src/main.rs` | the notification click handler; new icons |
| `crates/pulpo-server/src/pulls.rs` (new) | the GraphQL query, parsing, trusted authors, items, the message, the schedule, `pulls.json` |
| `crates/pulpo-server/src/proto.rs` | `PullInfo`, `PullState`, `Review`, `Checks`, `ToClient::Pulls`, `ToServer::WatchPull`; `PROTOCOL` 5 |
| `crates/pulpo-server/src/server.rs` | the worker thread, `Event::Pull`, delivery, broadcast, the toggle, forgetting a deleted workspace |
| `crates/pulpo-server/src/chats.rs` | `accepts(workspace)`: a running, writable chat; a turn's end reported for the immediate poll |
| `crates/pulpo-server/src/git.rs` | `pull_request` and its test go (the watcher replaces it) |
| `crates/pulpo-desktop/src/sidebar.rs` | the badge, the menu toggle |
| `crates/pulpo-desktop/src/shell.rs` | the title bar chip; the GitHub button and ⌘⇧G from `Model::pulls`; the interim gh poll goes |
| `crates/pulpo-desktop/tests/server.rs` | the watcher end to end with a fake `gh` in `<state>/bin` |
| spec | "What the build decided" under Notifications and PR watcher |

## Shared types (Task 2, used by Tasks 3 and 4)

```rust
// crate::proto
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PullState { Open, Draft, Merged, Closed }

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Review { Approved, ChangesRequested }

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Checks { Pending, Passing, Failing }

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

// ToClient::Pulls { list: Vec<PullInfo> }   only workspaces that have a pull request
// ToServer::WatchPull { workspace: u64, on: bool }

// crate::pulls
pub struct Pull { pub info: PullInfo /* workspace and watching filled by the server */, pub head: String, pub items: Vec<Item> }
pub struct Item { pub id: String, pub text: String }   // text: one entry of the message, already formatted
```

---

### Task 1: Agent notifications

**Files:** `crates/pulpo-desktop/src/model.rs`, `crates/pulpo-desktop/src/main.rs`.

- [ ] In `Model`, add `notified: HashMap<u64, std::time::Instant>`. In the `Chats` arm, before replacing `self.chats`, find each chat whose status changed from a different status in the old list into `Waiting` or `ToRead`; when `!window.is_window_active()`, post with `cx.show_system_notification(SystemNotification { tag: format!("workspace-{id}").into(), title, body, actions: vec![] })` through one `fn notify(&mut self, workspace: u64, body: String, active: bool, cx: &App)` that applies the 10 s limit (Task 4 reuses it). A workspace missing from the old list (first list, reconnect, new workspace) never notifies. The title is the workspace's name as the title bar builds it: move that `several` / `repo / label` logic out of `shell.rs` into one `Model::title(&Workspace) -> String` both use.
- [ ] In `main.rs` `gui()`, after the window opens: `cx.on_system_notification_response(move |response, cx| ...)` parses `workspace-<id>`, sets `(m.current, m.new_workspace) = (Some(id), false)` with `cx.notify()` on the model, `cx.activate(true)` and `window.activate_window()`.
- [ ] Tests in `model.rs`: `notifies_only_when_away_once_per_ten_seconds` (apply `Chats` lists in a `VisualTestContext`; no notification on the first list; `Working` to `Waiting` with the window active: none; `deactivate_window()` then `Working` to `ToRead`: one with the right tag, title, body; another transition within 10 s: none; a turn that ends with `Working` again: none), and `a_click_on_a_notification_selects_its_workspace` (register the handler the way `gui()` does through a shared `pub fn on_notification_click(model, handle, cx)`, then `simulate_system_notification_response`).
- [ ] `make test`; commit `Notify when an agent waits for you or finishes, while the window is away`.

### Task 2: Reading a pull request from gh

**Files:** `crates/pulpo-server/src/pulls.rs` (new), `crates/pulpo-server/src/lib.rs`, `crates/pulpo-server/src/proto.rs`.

- [ ] Shared types above in `proto.rs`; `PROTOCOL` to 5.
- [ ] `pulls.rs`: `const QUERY: &str`, one GraphQL query with variables `owner`, `repo`, `branch` (passed as `-F owner={owner} -F repo={repo} -f branch=<branch>`): `viewer { login }` and `repository.pullRequests(headRefName: $branch, first: 1, orderBy: {field: CREATED_AT, direction: DESC})` with `number url state isDraft reviewDecision`, `commits(last: 1) { nodes { commit { oid statusCheckRollup { state contexts(first: 100) { nodes { __typename ... on CheckRun { name conclusion detailsUrl databaseId } ... on StatusContext { context state targetUrl } } } } } } }`, `reviewThreads(first: 100) { nodes { isResolved path line comments(first: 50) { nodes { id url body author { __typename login } authorAssociation } } } }`, `reviews(last: 50) { nodes { id url body state author { __typename login } authorAssociation } }`, `comments(last: 100) { nodes { id url body author { __typename login } authorAssociation } }`. `// shortcut:` note on those page sizes.
- [ ] `pub fn parse(json: &[u8]) -> Result<Option<Pull>, String>`: `None` when the branch has no PR; `state` from `isDraft`/`state`; `review` from `reviewDecision`; `checks` from the rollup state (`SUCCESS` passing, `FAILURE`/`ERROR` failing, `PENDING`/`EXPECTED` pending); `unresolved` counts unresolved threads; `comments` counts every thread comment, review with a body, and conversation comment. Items, each only when `trusted(author, association, viewer)` (`OWNER`/`MEMBER`/`COLLABORATOR`, or `__typename == "Bot"` or a login ending in `[bot]`, and not the viewer): comments on unresolved threads (id = comment id, text names the author, `path` and `line`, quotes the body, links the url), reviews with a non-empty body (`<author> reviewed (changes requested|approved|commented)`), conversation comments; and failing checks, trusted by nature (`CheckRun` conclusion `FAILURE`, `TIMED_OUT`, `STARTUP_FAILURE` or `ACTION_REQUIRED`; `StatusContext` `FAILURE`/`ERROR`), id `check:<oid>:<name>`, text with the name, the short commit and the link.
- [ ] `pub fn message(number: u64, url: &str, items: &[Item]) -> String`: `New feedback on pull request #<n> (<url>):`, the items as a list, then `Propose what to do about it, and don't push without asking me first.`
- [ ] `pub fn fetch(root: &Path) -> Result<Option<Pull>, String>` runs `gh api graphql -f query=QUERY -F owner={owner} -F repo={repo} -f branch=<git::branch(root)>` in `root` (no branch: `Ok(None)`), then `parse`. For each failing `CheckRun` whose `detailsUrl` contains `/actions/runs/`, append the last 40 lines of `gh run view --job <databaseId> --log-failed` to its item text when that succeeds.
- [ ] Unit tests with JSON fixtures written inline: `reads_state_review_checks_and_counts`, `only_trusted_authors_are_delivered` (an outsider, the viewer, a bot, a member, a resolved thread's comment), `failing_checks_are_items_per_commit`, `no_pull_request_is_none_and_bad_json_is_an_error`, and `items_are_new_once` for the `Delivered` set of Task 3 if it lives here.
- [ ] `make test`; commit `Read a branch's pull request, its checks and its trusted feedback from gh`.

### Task 3: The watcher in the server

**Files:** `crates/pulpo-server/src/pulls.rs`, `crates/pulpo-server/src/server.rs`, `crates/pulpo-server/src/chats.rs`, `crates/pulpo-server/src/git.rs`, `crates/pulpo-desktop/tests/server.rs`.

- [ ] `pulls.rs`: `Store { delivered: HashMap<u64, Vec<String>>, off: Vec<u64> }`, `load()`/`save()` as `pulls.json` (`pulls-nested.json` for a nested server, like `chats-nested`) with `server::write_private`. `Store::fresh(&mut self, workspace, items) -> Option<Vec<Item>>`: no record yet means record every id and return `None` (the baseline); else the items not yet recorded. Recording happens only once a delivery is accepted (`Store::mark`).
- [ ] The schedule, pure and tested (`polls_on_a_backoff_and_at_once_after_a_turn`): per workspace, `next: Instant`, `quiet: u32` (polls in a row with the same `PullInfo`), `errors: u32`, `done: Option<String>` (the branch whose PR is merged or closed). 30 s, 2 min after 10 quiet polls, `30 s * 2^errors` up to 5 min on errors; `poll_now(workspace)` on a turn's end and a branch change. Intervals come from `PULPO_DESKTOP_PR_POLL_SECS` when set (tests use 1), as `PULPO_DESKTOP_SERVER_IDLE_SECS` does.
- [ ] The worker: one thread started in `Server::new`, given `(workspace, root)` jobs through a channel and answering `Event::Pull(workspace, branch, Result<Option<Pull>, String>)`. The main loop, every `TICK`, sends a job for each Ready workspace that is due and not already in flight.
- [ ] `Event::Pull` in the main loop: on `Ok(Some(pull))` keep its `PullInfo` (with `watching = !store.off.contains(ws)`), and when watching and `store.fresh` returns items and `chats.accepts(ws)`, send `ToServer::Prompt { text: pulls::message(..), .. }` through `self.chats.request` and `store.mark`; on `Ok(None)` or `Err` drop the workspace's info. Broadcast `ToClient::Pulls` when the list changed (on connect too, like `Chats`).
- [ ] `ToServer::WatchPull { workspace, on }` updates `store.off`, saves, rebroadcasts. A deleted workspace drops its info, schedule and record.
- [ ] `chats.rs`: `pub fn accepts(&self, workspace) -> bool` (a chat running, ready, not read-only), and a way for the server to learn a turn ended (e.g. `Chats::event` returns or records workspaces whose `Entry::Ended` just passed) for `poll_now`.
- [ ] `git.rs`: drop `pull_request`, `parse_pull_request` and their test (Task 4 drops the app's use; keep the build green by doing both in Task 4 if needed).
- [ ] `tests/server.rs`, with a fake `gh` script in `<state>/bin` printing a fixture chosen by a file the test rewrites, and the fake agent: `delivers_new_feedback_once_across_restarts` (first poll: baseline, nothing sent; a new member comment: one prompt in the transcript; a server restart: not sent again), `holds_feedback_until_the_chat_can_take_it`, `the_toggle_stops_deliveries_but_keeps_the_info`, `a_failing_gh_shows_no_pull_request_and_backs_off`.
- [ ] `make test`; commit `Watch each workspace's pull request and send new feedback to its agent`.

### Task 4: Pull requests in the app

**Files:** `crates/pulpo-desktop/src/model.rs`, `sidebar.rs`, `shell.rs`, `main.rs`.

- [ ] `Model::pulls: Vec<PullInfo>` from `ToClient::Pulls`; `Model::pull(id)`. PR notifications from the change between the old and new entry of the same workspace (a rise in `comments`, `checks` turning `Failing`, `review` turning `Approved`, `state` turning `Merged`), through Task 1's `notify`; no old entry, no notification.
- [ ] Sidebar: the badge after the label (glyph by state, color by need, tooltip in words, as in Decisions), ids `pull-<id>`; the menu item `Send pull request feedback to the agent` with a check when `watching`, sending `ToServer::WatchPull`, only when the workspace has a pull request.
- [ ] Title bar chip after the branch, id `pull-request`, opening the url on click with the ⌘⇧G tooltip; the panel button and ⌘⇧G read `Model::pull(current)` (open or draft only). Remove `pull_request`, `pull_request_asked`, `PULL_REQUEST_POLL` and the gh part of `watch_branch` from `shell.rs`, and `git::pull_request` if Task 3 left it.
- [ ] Register `GitPullRequest`, `GitPullRequestDraft`, `GitMerge`, `GitPullRequestClosed` in `icon_assets!`.
- [ ] Tests: `model.rs` `notifies_on_pull_request_news` ; `sidebar.rs` `a_pull_request_shows_a_badge_that_says_its_state` and `the_menu_toggles_sending_feedback`; `shell.rs` update `the_pull_request_opens_from_its_button_and_cmd_shift_g` to set `Model::pulls`, drop `the_end_of_a_turn_asks_for_the_pull_request_again`, add `the_title_bar_shows_the_pull_request`.
- [ ] Screenshot the sidebar and title bar with the sandboxed harness (memory: screenshots only, no synthetic input), side by side with the branch chip, and check icon sizes.
- [ ] `make test`; commit `Show each workspace's pull request in the sidebar and the title bar, and notify on its news`.

### Task 5: Spec and wrap-up

- [ ] Spec: "What the build decided" under Notifications and PR watcher, from this plan's Decisions; remove the "Built early" interim paragraph's gh polling sentence.
- [ ] Follow-ups doc: anything deferred (page sizes, log tail only for GitHub Actions, notifications not dismissed when read).
- [ ] `make test`, `make install`; commit `Note what slice 6 decided`.
