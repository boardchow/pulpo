# Slice 1: App shell, server and workspaces. Implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or
> superpowers:executing-plans to implement this plan task by task. Steps use checkbox (`- [ ]`) syntax for
> tracking.

**Goal:** A Pulpo.app window, backed by a background server, that creates, lists, renames, resets and deletes
workspaces (isolated worktrees with their own Docker project, database copy and ports, or the repo's own
folder), in Pulpo Dark.

**Architecture:** One Cargo workspace with two crates.

- `pulpo-server` (library, no GPUI) holds:
  - Pulpo's ported non-UI code: paths, git, processes, projects, repository discovery, worktrees and recipes;
  - a workspace registry;
  - the wire protocol;
  - the server (`serve`) and the client side of the socket.
- `pulpo-desktop` (binary, GPUI and gpui-kit) is the window. It is also the server's executable: `pulpo-desktop serve`
  runs the server, and `pulpo-desktop forget-workspace <root>` is the subcommand the teardown script calls.

The app talks to the server over a Unix socket using Pulpo's framing. It calls pure-read library functions
(repository discovery, the deletion warning) directly.

**Tech stack:**

- Rust 1.92, edition 2024.
- `gpui-kit = "0.11.0"` (GPUI through `use gpui_kit::*`, components through `gpui_kit::component`).
- `smol` for the channel into GPUI.
- From Pulpo's `Cargo.toml`: `anyhow`, `serde`, `serde_json`, `toml`, `libc`, `ignore`.

**Spec:** `docs/superpowers/specs/2026-11-25-pulpo-desktop-design.md`. Read its sections "Architecture",
"Coexistence with the Pulpo TUI", "Workspaces", "The screen", "Keys", "Look" and "Persistence" before starting.

**Source being ported:** `/Users/valentin.karkouz/Documents/code/pulpo` (read-only; never modify it). File
references like `pulpo:src/worktree.rs:406` point there.

**Not in this slice** (later plans): terminals, chats, Changes, Files, the PR watcher, notifications, the
command palette, the agent picker in the New workspace dialog, nested servers.

## Global Constraints

- macOS 15+. Rust 1.92+, edition 2024 in every crate.
- Depend on `gpui-kit = "0.11.0"` only. Never depend on `gpui-pre` or the crates.io `gpui` directly. Never
  override GPUI versions.
- License MIT. Never copy code from Zed's GPL crates (`terminal`, `terminal_view`, `agent_ui`).
- State folder `~/.local/state/pulpo-desktop/` (`$XDG_STATE_HOME/pulpo-desktop`).
- Config folder `~/.config/pulpo-desktop/` (`$XDG_CONFIG_HOME/pulpo-desktop`).
- Workspaces folder `~/.pulpo-desktop/workspaces/<repo>/<name>`.
- Ports: blocks of `10` from `30000`.
- Pulpo's per-repository settings `~/.config/pulpo/repos/<repo>.toml` are read only when
  `~/.config/pulpo-desktop/repos/<repo>.toml` doesn't exist.
- Every git call runs with `GIT_TERMINAL_PROMPT=0` in its own session (`setsid`), as Pulpo does.
- Server socket `<state>/server/sock`: mode 0600 in a 0700 folder. Socket paths are limited to 104 bytes, so
  tests use a short `/tmp/pa-<pid>` state root.
- Coding rules: the repo's `AGENTS.md`, adapted from Pulpo's in Task 1.
  - Smallest complete change; comments only for a non-obvious why.
  - Never use the em dash, in code, UI, docs or commits.
  - UI words: project, workspace, terminal, files, changes.
- Pulpo Dark colors:
  - background `#090909`
  - panels `#101012`
  - borders `#232429`
  - accent `#5E6AD2`
  - text `#E3E4E7`
  - muted `#97979A`
  - dim `#595A5C`
  - hover `#1E2025`
  - red `#EB5757`, green `#4CB782`, yellow `#FCC581`, blue `#8FA4FF`, magenta `#F1ADE0`
- `make test` must pass at the end of every task.

## Review Focus

1. **A repository with no commits, or a folder that isn't a repository.** Creating an isolated workspace is
   refused with Pulpo's readable message. The app shows it as an error toast and keeps running. *(Test in
   Task 6.)*
2. **Two app launches at the same moment.** Exactly one server ends up running and both apps connect to it.
   *(Test in Task 5.)*
3. **A workspace name with spaces, slashes, capitals or accents, or a name already used in that repository.**
   The branch and folder are slugged; a duplicate is refused with a message, never overwritten. *(Tests in
   Tasks 3 and 4.)*
4. **The server dies while a setup script runs.** On the next start the workspace isn't stuck at "setting up".
   It becomes ready or setup failed according to the log. *(Test in Task 4.)*
5. **Deleting a workspace whose folder was already removed by hand.** The containers, override and registry
   entry are still cleaned up, and the workspace leaves the list. *(Test in Task 6.)*

---

## File structure

```
pulpo-desktop/
├── Cargo.toml                     workspace: members, shared deps, dev profile opt-levels
├── Makefile                       test, run, bundle, install, docker
├── AGENTS.md                      coding rules (from Pulpo's)
├── LICENSE                        MIT
├── .gitignore                     /target, .DS_Store, .superpowers/
├── packaging/Info.plist           bundle metadata
├── crates/pulpo-server/
│   ├── Cargo.toml
│   └── src/
│       ├── lib.rs                 module list
│       ├── paths.rs               state, config, workspaces folders; test root
│       ├── git.rs                 ported: toplevel, main_repo, worktrees, init, branch
│       ├── procs.rs               ported verbatim
│       ├── projects.rs            ported project.rs (projects file)
│       ├── repos.rs               ported find_repos as discover()
│       ├── worktree.rs            ported worktree.rs (creation, recipes, scripts)
│       ├── workspaces.rs          NEW registry: Workspace, Kind, Phase, flock'd JSON
│       ├── proto.rs               ported framing + this slice's messages
│       ├── scripts.rs             running setup/removal/reset in their own process group
│       ├── server.rs              serve(): socket, handshake, requests, idle exit, upgrade
│       └── client.rs              connect(), Link, detached start
└── crates/pulpo-desktop/
    ├── Cargo.toml
    ├── src/
    │   ├── main.rs                dispatch: serve | forget-workspace | GUI
    │   ├── theme.rs               Pulpo Dark on gpui-kit's Theme
    │   ├── model.rs               Model entity: workspaces, current, link, groups()
    │   ├── shell.rs               root view: title bar, sidebar, chat placeholder, right panel
    │   ├── sidebar.rs             workspaces grouped by repository
    │   ├── new_workspace.rs       the New workspace dialog
    │   ├── actions.rs             rename, reset database, open in Finder, delete, setup log
    │   ├── keys.rs                actions and key bindings, menus
    │   ├── layout.rs              layout.json: current workspace, divider sizes
    │   └── upgrade.rs             should_upgrade()
    └── tests/
        ├── common/mod.rs          wire-protocol client, temp state, temp repos
        └── server.rs              end-to-end server tests (spawn `pulpo-desktop serve`)
```

---

### Task 1: Repository, workspace crates and paths

**Files:**
- Create: `Cargo.toml`, `Makefile`, `AGENTS.md`, `LICENSE`, `.gitignore`
- Create: `crates/pulpo-server/Cargo.toml`, `crates/pulpo-server/src/lib.rs`, `crates/pulpo-server/src/paths.rs`
- Create: `crates/pulpo-desktop/Cargo.toml`, `crates/pulpo-desktop/src/main.rs` (prints nothing yet, `fn main() {}`)

**Interfaces:**
- Produces, in `pulpo_server::paths`:
  - `pub fn state_dir() -> PathBuf`
  - `pub fn config_dir() -> PathBuf`
  - `pub fn workspaces_dir() -> PathBuf`
  - `pub fn pulpo_config_dir() -> PathBuf` (`$XDG_CONFIG_HOME/pulpo`, else `~/.config/pulpo`)
  - `#[cfg(any(test, feature = "test-support"))] pub fn use_test_root(root: &Path)`: thread-local; while set,
    the four folders are `root/state`, `root/config`, `root/workspaces`, `root/pulpo-config`.

  Feature `test-support` on `pulpo-server`.

- [ ] **Step 1: Initialize the repository and the workspace.**
  - `git init`.
  - `.gitignore`: `/target`, `.DS_Store`, `.superpowers/`.
  - MIT `LICENSE` copied from `pulpo:LICENSE`.
  - Root `Cargo.toml`: `[workspace] members = ["crates/*"]`, `resolver = "3"`, plus `[workspace.dependencies]`:
    - Pulpo's versions of `anyhow`, `ignore`, `libc`, `serde` (derive), `serde_json`, `toml`;
    - `gpui-kit = "0.11.0"`;
    - `smol = "2"`.
  - Add the `[profile.dev.package]` opt-level 3 block for: `gpui-pre`, `gpui-component`, `gpui-kit`,
    `gpui-kit-assets`, `gpui-pre-platform`, `rustybuzz`, `taffy`, `ttf-parser`.
  - `AGENTS.md`: Pulpo's `AGENTS.md` with these changes:
    - "Mac terminal app" becomes "Mac app (GPUI)";
    - PLAN.md becomes the spec's path;
    - drop the release and `web/` sections.
  - `Makefile` targets:
    - `test` = `cargo test`;
    - `run` = `cargo run -p pulpo-desktop`;
    - `docker` = `cargo test -p pulpo-server sets_up_any_compose_project -- --ignored`.

- [ ] **Step 2: Write the failing test** in `paths.rs`:

```rust
#[test]
fn folders_live_under_the_test_root() {
    let root = std::env::temp_dir().join(format!("pa-paths-{}", std::process::id()));
    use_test_root(&root);
    assert_eq!(state_dir(), root.join("state"));
    assert_eq!(config_dir(), root.join("config"));
    assert_eq!(workspaces_dir(), root.join("workspaces"));
    assert_eq!(pulpo_config_dir(), root.join("pulpo-config"));
}

#[test]
fn folders_default_to_pulpo_desktops_own() {
    assert!(workspaces_dir().ends_with(".pulpo-desktop/workspaces"));
    assert!(state_dir().ends_with("pulpo-desktop"));
    assert!(config_dir().ends_with("pulpo-desktop"));
    assert!(pulpo_config_dir().ends_with("pulpo"));
}
```

- [ ] **Step 3: Run it.** `cargo test -p pulpo-server paths`. Expected: FAIL, the functions don't exist.
- [ ] **Step 4: Implement `paths.rs`.**
  - Env first: `XDG_STATE_HOME` / `XDG_CONFIG_HOME`, then `HOME`.
  - The test-root override is a `thread_local!`, as in `pulpo:src/agents.rs:17`.
- [ ] **Step 5: Run it.** `make test`. Expected: PASS. `cargo build -p pulpo-desktop` also builds (it pulls
  gpui-kit, so the first build takes minutes).
- [ ] **Step 6: Commit.** `git add -A && git commit -m "Start the repository: two crates and their folders"`

---

### Task 2: Port git, procs, projects and repository discovery

**Files:**
- Create: `crates/pulpo-server/src/git.rs` (from `pulpo:src/git.rs`, without `blame`, `parse_blame`, `ago`)
- Create: `crates/pulpo-server/src/procs.rs` (verbatim from `pulpo:src/procs.rs`)
- Create: `crates/pulpo-server/src/projects.rs` (from `pulpo:src/project.rs`)
- Create: `crates/pulpo-server/src/repos.rs` (from `pulpo:src/search.rs:185-221`)

**Interfaces:**
- Consumes: `paths::config_dir()`.
- Produces:
  - `git::toplevel(&Path) -> Option<PathBuf>`
  - `git::main_repo(&Path) -> Option<PathBuf>`
  - `git::worktrees(&Path) -> Vec<PathBuf>`
  - `git::init(&Path) -> Result<(), String>`
  - `git::branch(&Path) -> Option<String>` (Pulpo's `status(root).branch`, flattened)
  - `procs::{Proc, table, tree}`
  - `projects::registered() -> Vec<PathBuf>`, `projects::register(&Path)`, `projects::unregister(&Path)`. The
    file is `config_dir()/projects`.
  - `repos::discover(home: &Path) -> Vec<PathBuf>`: absolute paths, sorted, excluding `projects::registered()`.

- [ ] **Step 1: Port the existing tests.**
  - `init_makes_a_repository_in_a_new_folder` (git);
  - `follows_a_terminal_process_tree` (procs).
- [ ] **Step 2: Write the new failing tests:**

```rust
// projects.rs
#[test]
fn registering_moves_a_project_to_the_front() {
    crate::paths::use_test_root(&scratch("projects"));
    register(Path::new("/a")); register(Path::new("/b")); register(Path::new("/a"));
    assert_eq!(registered(), vec![PathBuf::from("/a"), PathBuf::from("/b")]);
    unregister(Path::new("/a"));
    assert_eq!(registered(), vec![PathBuf::from("/b")]);
}

// repos.rs
#[test]
fn finds_repositories_but_not_worktrees_or_skipped_folders() {
    // home/code/one/.git (dir), home/code/two/.git (file, a worktree), home/node_modules/three/.git (dir),
    // home/.hidden/four/.git (dir), home/code/one/inner/.git (dir, inside a repo)
    let home = /* build that tree in a scratch folder */;
    assert_eq!(discover(&home), vec![home.join("code/one")]);
}
```

  A shared `#[cfg(test)] pub(crate) fn scratch(name: &str) -> PathBuf` in `lib.rs` makes
  `temp_dir()/pa-<name>-<pid>`, emptied.

- [ ] **Step 3: Run them.** `cargo test -p pulpo-server`. Expected: FAIL to compile.
- [ ] **Step 4: Port the four modules.**
  - Replace `crate::project` with `crate::projects`.
  - `discover` returns `PathBuf`s; the `~/` display is the app's job.
- [ ] **Step 5: Run them.** `make test`. Expected: PASS.
- [ ] **Step 6: Commit.** `git commit -am "Port git, process, project and repository helpers"`

---

### Task 3: Port worktree creation, recipes and scripts

**Files:**
- Create: `crates/pulpo-server/src/worktree.rs` (from `pulpo:src/worktree.rs`)

**Interfaces:**
- Consumes: `paths::{state_dir, config_dir, workspaces_dir, pulpo_config_dir}`, `git::worktrees`.
- Produces (signatures as in Pulpo unless noted):
  - Types: `Worktree`, `Config`, `Guess`.
  - Functions:
    - `guess`, `compose_file`, `compose_project`, `config(repo, checkout)`, `config_path(repo)`;
    - `root_of(repo, name)`, `env(&Worktree)`, `unsaved(&Worktree)`, `kept_branch(&Worktree)`, `same_path`,
      `quote`;
    - `setup_script(&Worktree, &Config, &[String])`, `removal_script(&Worktree, exe)`,
      `teardown_script(&Worktree, &Config, exe)`.
  - Changed:
    - `pub fn create(repo: &Path, name: &str, branch: Option<&str>, config: &Config, taken: &BTreeSet<u16>) -> Result<(Worktree, Vec<String>)>`.
      Ports come from `allocate(taken, ..)`. The registry no longer lives here (Task 4 owns it and passes
      `taken` under its lock).
    - `Worktree` loses `kind` (`Kind::Copy` is not ported: no copies in this app).
  - New: `pub fn slug(text: &str) -> String`. Lowercase ASCII letters, digits, `-` and `_` are kept; every
    other character becomes `-`; runs of `-` collapse to one; leading and trailing `-` and spaces are trimmed.
  - Removed:
    - `all`, `update`, `forget`, `registry_path`;
    - every `Kind::Copy` branch, including `unsaved`'s copy-only checks;
    - the test `counts_only_what_the_copy_alone_has`.

- [ ] **Step 1: Port all of Pulpo's worktree tests except the copy one.**
  - `guesses_a_rails_app`, `warns_about_what_workspaces_share`, `allocates_free_blocks`,
    `names_compose_projects_like_compose`;
  - `scripts_use_the_workspace`, `removal_stops_when_a_step_fails`, `sets_up_any_compose_project_on_its_own`
    (`#[ignore]`);
  - `layers_settings`, `stops_a_fetch_that_hangs_with_what_it_started`, `names_branches_and_overrides`;
  - `makes_a_worktree_from_the_remote_and_removes_it`, `mounts_main_git_where_a_service_mounts_the_workspace`;
  - `starts_from_what_it_can_reach`, `includes_env_files_and_what_is_named`.

  Their `Scratch` helper uses `paths::use_test_root` instead of three thread-locals. Update the expected port
  numbers to the new base.

- [ ] **Step 2: Write the new failing tests:**

```rust
#[test]
fn ports_start_at_thirty_thousand() {
    let free = |_| true;
    assert_eq!(allocate(&BTreeSet::new(), 1, free), Some((30000..30010).collect()));
}

#[test]
fn reads_pulpos_settings_until_the_app_has_its_own() {
    let s = Scratch::new("fallback");
    let repo = s.join("shop"); /* git repo, no compose file */
    std::fs::create_dir_all(paths::pulpo_config_dir().join("repos")).unwrap();
    std::fs::write(paths::pulpo_config_dir().join("repos/shop.toml"), "setup = \"make seed\"\n").unwrap();
    assert_eq!(config(&repo, &repo).unwrap().0.setup, "make seed");
    std::fs::create_dir_all(paths::config_dir().join("repos")).unwrap();
    std::fs::write(config_path(&repo), "setup = \"make other\"\n").unwrap();
    assert_eq!(config(&repo, &repo).unwrap().0.setup, "make other");
}

#[test]
fn slugs_names_for_folders_branches_and_compose() {    // Review Focus 3
    assert_eq!(slug("Fix Café/Login"), "fix-caf-login");
    assert_eq!(slug("  --Hello__World--  "), "hello__world");
    assert_eq!(slug("ü"), "");
}
```

  `create` keeps Pulpo's check that refuses anything but a slug, so the slug is the only name that reaches git
  and Compose.

- [ ] **Step 3: Run them.** `cargo test -p pulpo-server worktree`. Expected: FAIL to compile.
- [ ] **Step 4: Port `worktree.rs`.**
  - `FIRST_PORT` becomes `30000`.
  - The config folder becomes `paths::config_dir()/repos`.
  - In `config`, when `config_path(repo)` doesn't exist and `pulpo_config_dir()/repos/<repo>.toml` does, read
    that file as the TOML layer and don't write a starter file.
  - The registry, compose override and log paths use `paths::state_dir()`.
  - The teardown's last step becomes `<exe> forget-workspace <root>` with the app's binary.
- [ ] **Step 5: Run them.** `make test`. Expected: PASS. Docker-dependent tests skip without Docker, as in Pulpo.
- [ ] **Step 6: Commit.** `git commit -am "Port worktree creation, recipes and scripts"`

---

### Task 4: The workspace registry, with phases and folder workspaces

**Files:**
- Create: `crates/pulpo-server/src/workspaces.rs`
- Modify: `crates/pulpo-server/src/worktree.rs`. Add `reset_db_script`; factor the database copy out of
  `setup_script` into `fn copy_db(wt: &Worktree, config: &Config) -> String`, which both use.

**Interfaces:**
- Consumes: `worktree::{create, Worktree, Config, config}`, `paths::state_dir`.
- Produces:

```rust
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind { Isolated, Folder }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    Ready,
    SettingUp { pid: i32, log: PathBuf },
    SetupFailed { log: PathBuf },
    Removing { pid: i32, log: PathBuf },
    RemoveFailed { log: PathBuf },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: u64,
    pub label: String,             // the name shown; rename changes only this
    pub repo: PathBuf,
    pub root: PathBuf,             // the worktree, or the repo itself for Folder
    pub kind: Kind,
    pub phase: Phase,
    pub worktree: Option<Worktree>, // Some for Isolated
}
```

  Functions, all under `flock(state_dir()/workspaces.lock)` on `state_dir()/workspaces.json`, written via
  `.tmp` and rename:
  - `pub fn all() -> Vec<Workspace>`
  - `pub fn add_folder(repo: &Path) -> Result<Workspace>`: label = the repo's folder name, phase `Ready`.
  - `pub fn add_isolated(repo: &Path, label: &str, branch: Option<&str>, config: &Config) -> Result<(Workspace, Vec<String>)>`:
    - `label` is what the owner typed and is shown as is;
    - `worktree::slug(label)` names the folder, branch and Compose project; an empty slug is refused with
      "Name the workspace with at least one letter or digit.";
    - calls `worktree::create` with the ports already taken, inside the lock, and stores the result with phase
      `Ready`. The caller sets `SettingUp`.
  - `pub fn set_phase(id: u64, phase: Phase) -> Result<()>`
  - `pub fn rename(id: u64, label: &str) -> Result<()>`
  - `pub fn forget(id: u64) -> Result<()>`
  - `pub fn forget_root(root: &Path) -> Result<()>`: removes the Isolated entry with that root. Used by
    `forget-workspace`.
  - `pub fn settle(alive: impl Fn(i32) -> bool) -> Result<()>`: run at server start. A `SettingUp` or
    `Removing` entry whose pid isn't alive is decided by its log:
    - `SettingUp`: the log's last non-empty line starts with `✓` means `Ready`; otherwise `SetupFailed`.
    - `Removing`: if the folder is gone, forget the entry; otherwise `RemoveFailed`.
  - `pub fn reset_db_script(wt: &Worktree, config: &Config) -> Option<String>` in `worktree.rs`: `None` when
    `config.db` is empty. Otherwise a `set -e -o pipefail` script that:
    1. stops and removes the workspace's db service with its anonymous volumes (`docker compose -p <project> rm -s -f -v <db_service>`);
    2. empties its named volumes;
    3. runs `copy_db`;
    4. runs `docker compose -p <project> up -d <db_service>`;
    5. prints `✓ database reset` or `✗ database reset failed`.

  `id`s are `max(existing) + 1`, starting at 1.

- [ ] **Step 1: Write the failing tests:**

```rust
#[test]
fn folder_workspaces_share_the_repo_and_hold_no_ports() {
    let s = scratch("folders");
    let repo = /* git repo */;
    let a = add_folder(&repo).unwrap();
    let b = add_folder(&repo).unwrap();
    assert_ne!(a.id, b.id);
    assert_eq!((a.root.clone(), a.kind.clone(), a.worktree.clone()), (repo.clone(), Kind::Folder, None));
    assert_eq!(all().len(), 2);
}

#[test]
fn rename_changes_only_the_label() {
    /* add_isolated on a repo with origin */
    rename(ws.id, "Login bug").unwrap();
    let after = all().into_iter().find(|w| w.id == ws.id).unwrap();
    assert_eq!(after.label, "Login bug");
    assert_eq!((after.root, after.worktree), (ws.root, ws.worktree));
}

#[test]
fn refuses_a_name_already_in_use() {                   // Review Focus 3
    let (first, _) = add_isolated(&repo, "Fix Login", None, &config).unwrap();
    assert_eq!(first.label, "Fix Login");
    assert!(first.root.ends_with("shop/fix-login"));
    assert!(add_isolated(&repo, "fix-login", None, &config).is_err());
    assert!(first.root.is_dir());
    assert_eq!(all().len(), 1);
}

#[test]
fn isolated_workspaces_never_share_ports() {
    let (a, _) = add_isolated(&repo, "one", None, &config).unwrap();
    let (b, _) = add_isolated(&repo, "two", None, &config).unwrap();
    assert_ne!(a.worktree.unwrap().port, b.worktree.unwrap().port);
}

#[test]
fn a_setup_whose_server_died_is_decided_by_its_log() {     // Review Focus 4
    let ok_log = s.join("ok.log");   std::fs::write(&ok_log, "step\n✓ shop-one is ready\n").unwrap();
    let bad_log = s.join("bad.log"); std::fs::write(&bad_log, "step\nboom\n").unwrap();
    /* two folder workspaces */ set_phase(a, Phase::SettingUp { pid: 999_999, log: ok_log.clone() }).unwrap();
    set_phase(b, Phase::SettingUp { pid: 999_999, log: bad_log.clone() }).unwrap();
    settle(|_| false).unwrap();
    assert_eq!(phase_of(a), Phase::Ready);
    assert_eq!(phase_of(b), Phase::SetupFailed { log: bad_log });
}

#[test]
fn reset_script_copies_the_database_like_setup() {
    /* Worktree + Config with db = "postgres", db_service = "db", as in scripts_use_the_workspace */
    let script = reset_db_script(&wt, &config).unwrap();
    assert!(script.contains("rm -s -f -v db"));
    assert!(script.contains(&copy_db(&wt, &config)));
    assert!(script.contains("up -d db"));
    assert!(reset_db_script(&wt, &Config { db: String::new(), ..config }).is_none());
}
```

  Also extend the `#[ignore]` Docker test `sets_up_any_compose_project_on_its_own`. After setup:
  1. insert a row into the workspace's database;
  2. run `reset_db_script`;
  3. assert the row is gone and main's rows are there.

- [ ] **Step 2: Run them.** `cargo test -p pulpo-server workspaces`. Expected: FAIL to compile.
- [ ] **Step 3: Implement `workspaces.rs`, `copy_db` and `reset_db_script`.** `setup_script`'s output must stay
  byte-identical (the ported `scripts_use_the_workspace` checks it).
- [ ] **Step 4: Run them.** `make test`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -am "Keep workspaces in a registry, with setup phases and folder workspaces"`

---

### Task 5: Protocol, server lifecycle and client

**Files:**
- Create: `crates/pulpo-server/src/proto.rs` (framing from `pulpo:src/proto.rs`)
- Create: `crates/pulpo-server/src/server.rs`, `crates/pulpo-server/src/client.rs`
- Modify: `crates/pulpo-desktop/src/main.rs`. `serve` dispatches to `pulpo_server::server::serve(&args[2..])`.
  `forget-workspace <root>` calls `workspaces::forget_root`.
- Create: `crates/pulpo-desktop/tests/common/mod.rs`, `crates/pulpo-desktop/tests/server.rs`

**Interfaces:**
- Produces, in `proto`:
  - Constants: `PROTOCOL: u32 = 1`, `MAX_FRAME`. Frame kinds `JSON`, `OUTPUT`, `INPUT`: Output and Input are
    unused until terminals but keep their numbers.
  - `Frame`, `encode`, `read_frame` as in Pulpo.
  - Messages:

```rust
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToServer {
    Hello { protocol: u32 },
    Upgrade { exe: PathBuf },
    Create { repo: PathBuf, name: String, branch: Option<String>, isolated: bool },
    Delete { id: u64 },
    Rename { id: u64, label: String },
    ResetDatabase { id: u64 },
}
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToClient {
    Hello { protocol: u32, pid: u32, exe: PathBuf, built: u64 },
    Workspaces { list: Vec<Workspace> },
    Error { message: String },
}
```

- Produces, in `server`:
  - `pub fn serve(args: &[String]) -> Result<()>`: `[]` starts; `--resume <file>` and `--check-resume <file>`
    come in Task 7.
  - `pub fn dir() -> PathBuf` = `state_dir()/server`.
  - `pub fn socket() -> PathBuf` = `dir()/sock`.
  - `pub fn built(exe: &Path) -> u64` = mtime in seconds.
  - Behavior:
    - Answer `Hello` with `ToClient::Hello`, then a `Workspaces` message with the full list.
    - Broadcast the full list to every client after every change.
    - Idle exit after `PULPO_DESKTOP_SERVER_IDLE_SECS` (default 60) with no client and no running script.
- Produces, in `client`:
  - `pub enum Event { Message(ToClient), Gone }`
  - `#[derive(Clone)] pub struct Link`, with `pub fn send(&self, msg: &ToServer)`.
  - `pub fn connect(on_event: impl Fn(Event) + Send + 'static) -> Result<Link>`: connects, or starts
    `current_exe() serve` detached (`setsid`, cwd `/`, output appended to `dir()/log`) and retries every 50 ms
    for 5 s. It sends `Hello` and runs a reader thread.
  - `#[cfg(feature = "test-support")] pub fn recorder() -> (Link, Arc<Mutex<Vec<ToServer>>>)`: a Link that
    records instead of sending, for app tests.
- Produces, in `tests/common`:
  - `Conn::open(sock) -> Conn` (sends Hello), `Conn::send(&ToServer)`, `Conn::until(pred) -> ToClient`.
  - `fn state() -> PathBuf`: `/tmp/pa-<pid>-<n>`.
  - `fn serve(state) -> Child`: `CARGO_BIN_EXE_pulpo-desktop serve` with these environment variables:
    - `HOME=<state>/home`
    - `XDG_STATE_HOME=<state>/state`
    - `XDG_CONFIG_HOME=<state>/config`
    - `PULPO_DESKTOP_SERVER_IDLE_SECS=1`
  - `fn sock(state) -> PathBuf` = `<state>/state/pulpo-desktop/server/sock`.
  - `fn repo_with_origin(dir) -> PathBuf`: makes `dir/origin.git` (bare) and `dir/shop` (one commit, pushed,
    `origin/HEAD` set), and returns `dir/shop`.
  - `fn git(dir, args)` panics on failure; `fn git_out(dir, args) -> String`. Both pass
    `-c user.email=t@t -c user.name=t -c init.defaultBranch=main`.

- [ ] **Step 1: Write the failing unit tests in `proto.rs`.** Port `frames_round_trip` and `refuses_bad_frames`.
  Add:

```rust
#[test]
fn hello_keeps_its_shape() {
    assert_eq!(String::from_utf8(serde_json::to_vec(&ToServer::Hello { protocol: 1 }).unwrap()).unwrap(),
               r#"{"type":"hello","protocol":1}"#);
    assert_eq!(String::from_utf8(serde_json::to_vec(&ToServer::Upgrade { exe: "/x".into() }).unwrap()).unwrap(),
               r#"{"type":"upgrade","exe":"/x"}"#);
}
```

- [ ] **Step 2: Write the failing end-to-end tests in `tests/server.rs`:**

```rust
#[test]
fn lists_workspaces_on_hello_and_exits_when_idle() {
    let state = common::state();
    let mut server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    assert!(matches!(conn.until(|m| matches!(m, ToClient::Hello { .. })), ToClient::Hello { protocol: 1, .. }));
    assert_eq!(conn.until(|m| matches!(m, ToClient::Workspaces { .. })), ToClient::Workspaces { list: vec![] });
    drop(conn);
    assert!(server.wait().unwrap().success());
    assert!(!common::sock(&state).exists());
}

#[test]
fn two_launches_share_one_server() {                       // Review Focus 2
    let state = common::state();
    let (mut a, mut b) = (common::serve(&state), common::serve(&state));
    let mut conn = common::Conn::open(&common::sock(&state));
    let ToClient::Hello { pid, .. } = conn.until(|m| matches!(m, ToClient::Hello { .. })) else { unreachable!() };
    let exited_early = [&mut a, &mut b].into_iter().filter(|c| c.try_wait().unwrap().is_some()).count();
    assert_eq!(exited_early, 1);
    assert!([a.id(), b.id()].contains(&pid));
}
```

- [ ] **Step 3: Run them.** `cargo test -p pulpo-desktop --test server` and `cargo test -p pulpo-server proto`.
  Expected: FAIL.
- [ ] **Step 4: Implement `proto.rs`, `server.rs` (lifecycle only), `client.rs` and the `main.rs` dispatch.**
  - The server's start, `flock`, socket permissions, per-client reader and writer threads, the 4096-frame
    backlog with slow-client drop, and idle exit follow `pulpo:src/server.rs`: `start`, `serve`, `run`,
    `connect`, `send`, `broadcast`, without terminals.
  - The event loop is one `mpsc` channel, as in Pulpo.
- [ ] **Step 5: Run them.** `make test`. Expected: PASS.
- [ ] **Step 6: Commit.** `git commit -am "Serve workspaces over a socket, start the server on demand"`

---

### Task 6: Workspace requests: create, delete, rename, reset

**Files:**
- Create: `crates/pulpo-server/src/scripts.rs`
- Modify: `crates/pulpo-server/src/server.rs` (handle the four requests, call `workspaces::settle` at start)
- Modify: `crates/pulpo-desktop/tests/server.rs`

**Interfaces:**
- Consumes: `workspaces::*`, `worktree::{config, setup_script, removal_script, reset_db_script, env}`,
  `projects::register`.
- Produces:
  - `scripts::run(script: &str, dir: &Path, env: &[(String, String)], log: &Path) -> io::Result<Child>`:
    `sh -c`, stdin null, stdout and stderr appended to `log`, `process_group(0)`.
  - `scripts::log_path(kind: &str, project: &str) -> PathBuf` = `state_dir()/logs/<kind>-<project>.log`, where
    kind is `setup`, `remove` or `reset`.
  - Server behavior:
    - **`Create { isolated: true }`** runs on a thread:
      1. `config`, `add_isolated`, `projects::register(repo)`;
      2. write the creation notes at the top of the setup log;
      3. `set_phase(SettingUp)`, run `setup_script` in the worktree;
      4. on exit: status 0 sets `Ready`, otherwise `SetupFailed`.

      An error from `add_isolated` becomes `ToClient::Error { message }` to the requesting client, and nothing
      is registered.
    - **`Create { isolated: false }`**: `add_folder` and `projects::register`.
    - **`Delete`**:
      - an Isolated workspace gets `set_phase(Removing)`, then `removal_script` runs from the repo; it ends in
        `forget-workspace`, and a failure sets `RemoveFailed`;
      - a Folder workspace is just `forget`.
    - **`Rename`**: `rename`.
    - **`ResetDatabase`**: runs `reset_db_script` in the worktree, logged to `reset-<project>.log`. It shows
      `SettingUp` meanwhile and `Ready` or `SetupFailed` after. With no database, it sends
      `Error { message: "This workspace has no database to reset." }`.
    - Every change broadcasts `Workspaces`.

- [ ] **Step 1: Write the failing end-to-end tests:**

```rust
#[test]
fn creates_sets_up_and_removes_an_isolated_workspace() {
    let state = common::state(); let repo = common::repo_with_origin(&state.join("code"));
    std::fs::create_dir_all(state.join("config/pulpo-desktop/repos")).unwrap();
    std::fs::write(state.join("config/pulpo-desktop/repos/shop.toml"), "setup = \"echo seeded\"\n").unwrap();
    let _server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    conn.send(&ToServer::Create { repo: repo.clone(), name: "one".into(), branch: None, isolated: true });
    let list = conn.until(|m| matches!(m, ToClient::Workspaces { list } if list.iter().any(|w| w.phase == Phase::Ready && w.kind == Kind::Isolated)));
    let ws = /* that workspace */;
    assert!(ws.root.starts_with(state.join("home/.pulpo-desktop/workspaces/shop")));
    assert!(ws.root.is_dir());
    conn.send(&ToServer::Delete { id: ws.id });
    conn.until(|m| matches!(m, ToClient::Workspaces { list } if list.is_empty()));
    assert!(!ws.root.exists());
}

#[test]
fn a_failing_setup_says_so_and_keeps_its_log() {
    /* settings file with setup = "exit 3" */
    let ws = /* until a workspace with Phase::SetupFailed { .. } */;
    let Phase::SetupFailed { log } = ws.phase else { unreachable!() };
    assert!(std::fs::read_to_string(log).unwrap().contains("exit 3") );
}

#[test]
fn refuses_a_repository_without_commits() {                 // Review Focus 1
    let empty = state.join("code/empty"); std::fs::create_dir_all(&empty).unwrap();
    common::git(&empty, &["init"]);
    conn.send(&ToServer::Create { repo: empty, name: "x".into(), branch: None, isolated: true });
    assert!(matches!(conn.until(|m| matches!(m, ToClient::Error { .. })), ToClient::Error { .. }));
    assert_eq!(/* latest Workspaces list */, vec![]);
}

#[test]
fn deletes_a_workspace_whose_folder_is_already_gone() {     // Review Focus 5
    /* create isolated "one", wait Ready, then std::fs::remove_dir_all(&ws.root) */
    conn.send(&ToServer::Delete { id: ws.id });
    conn.until(|m| matches!(m, ToClient::Workspaces { list } if list.is_empty()));
    assert!(!common::git_out(&repo, &["worktree", "list"]).contains("one"));
}

#[test]
fn folder_workspaces_come_and_go_without_touching_the_repo() {
    conn.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false });
    let ws = /* until a Folder workspace */;
    assert_eq!(ws.root, repo);
    conn.send(&ToServer::Rename { id: ws.id, label: "Questions".into() });
    conn.until(|m| matches!(m, ToClient::Workspaces { list } if list[0].label == "Questions"));
    conn.send(&ToServer::Delete { id: ws.id });
    conn.until(|m| matches!(m, ToClient::Workspaces { list } if list.is_empty()));
    assert!(repo.join(".git").is_dir());
}
```

- [ ] **Step 2: Run them.** `cargo test -p pulpo-desktop --test server`. Expected: the new tests FAIL.
- [ ] **Step 3: Implement `scripts.rs` and the request handling.**
  - Reap script children from the event loop (`try_wait` each tick).
  - The removal script must cope with a missing folder. If Pulpo's guard refuses it, prune
    (`git worktree prune`) and still run `compose down` by project name.
- [ ] **Step 4: Run them.** `make test`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -am "Create, set up, rename, reset and delete workspaces from the server"`

---

### Task 7: Upgrade the server in place

**Files:**
- Modify: `crates/pulpo-server/src/server.rs`
- Modify: `crates/pulpo-desktop/tests/server.rs`

**Interfaces:**
- Consumes: `ToServer::Upgrade`.
- Produces:
  - `serve(["--resume", file])` and `serve(["--check-resume", file])`.
  - `struct Resume { version: u32, lock: RawFd, listener: RawFd, scripts: Vec<(u64, i32)> }`: the workspace id
    and pid of each running script, written to `dir()/upgrade.json` (0600).
  - Upgrade sequence (Pulpo's, minus terminals):
    1. disconnect clients;
    2. write `Resume`;
    3. `<exe> serve --check-resume <file>` with a 5 s limit;
    4. clear CLOEXEC on the lock and listener;
    5. `exec <exe> serve --resume <file>`.

    On any failure: carry on and send `ToClient::Error`. After resume, running scripts are still children:
    keep reaping them by pid with `waitpid`.

- [ ] **Step 1: Write the failing test:**

```rust
#[test]
fn an_upgrade_keeps_the_server_and_a_running_setup() {
    /* settings: setup = "sleep 2; echo done" ; create isolated "one" ; until SettingUp */
    let ToClient::Hello { pid, exe, .. } = /* the Hello */;
    conn.send(&ToServer::Upgrade { exe: exe.clone() });
    let mut again = common::Conn::open(&common::sock(&state));      // reconnects after the exec
    assert!(matches!(again.until(|m| matches!(m, ToClient::Hello { .. })), ToClient::Hello { pid: p, .. } if p == pid));
    again.until(|m| matches!(m, ToClient::Workspaces { list } if list.iter().any(|w| w.phase == Phase::Ready)));
}
```

- [ ] **Step 2: Run it.** `cargo test -p pulpo-desktop --test server an_upgrade`. Expected: FAIL.
- [ ] **Step 3: Implement the upgrade**, following `pulpo:src/server.rs:627-720`.
- [ ] **Step 4: Run it.** `make test`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -am "Upgrade the server in place, keeping running scripts"`

---

### Task 8: App shell: theme, model and the window

**Files:**
- Create: `crates/pulpo-desktop/src/theme.rs`, `model.rs`, `shell.rs`, `sidebar.rs`
- Modify: `crates/pulpo-desktop/src/main.rs` (the GUI path), `crates/pulpo-desktop/Cargo.toml` (`gpui-kit`, `smol`;
  dev: `gpui-kit` with `test-support`, `pulpo-server` with `test-support`)

**Interfaces:**
- Consumes: `client::{connect, Event, Link}`, `proto::ToClient`, `workspaces::{Workspace, Kind, Phase}`.
- Produces:
  - `theme::apply(cx: &mut App)`: `Theme::change(ThemeMode::Dark, None, cx)`, then in a second
    `Theme::update(cx, ...)`:
    - `background` = `#090909`;
    - `sidebar`, `popover`, `title_bar`, `tab_bar` = `#101012`;
    - `border`, `sidebar_border`, `title_bar_border`, `input` = `#232429`;
    - `primary`, `ring`, `sidebar_primary` = `#5E6AD2`;
    - `foreground`, `sidebar_foreground` = `#E3E4E7`;
    - `muted_foreground` = `#97979A`;
    - `accent`, `sidebar_accent`, `list_hover` = `#1E2025`;
    - `danger` = `#EB5757`, `success` = `#4CB782`, `warning` = `#FCC581`;
    - `radius` = `px(8.)`.
  - `pub struct Model { pub workspaces: Vec<Workspace>, pub current: Option<u64>, pub link: Option<Link>, pub connected: bool }`
    as an `Entity<Model>`, with:
    - `pub fn apply(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>)`:
      - `Workspaces` replaces the list and keeps `current` when it still exists, else picks the first;
      - `Error` pushes `Notification::error(message)`;
      - `Gone` sets `connected = false` and reconnects once a second.
    - `pub fn groups(&self) -> Vec<(PathBuf, Vec<&Workspace>)>`: by repo, repos in first-seen order,
      workspaces newest (highest id) first.
    - `pub fn current(&self) -> Option<&Workspace>`.
  - `pub struct Shell` (root view), rendering:
    - a `TitleBar` with `<repo name> / <label>` and the branch;
    - an `h_resizable("main")`:
      - the `Sidebar` (fixed 220 px);
      - the chat placeholder ("Chat arrives in slice 3", muted, centered);
      - the right panel: a `TabBar` (`segmented`, Changes · Files · Terminal) plus a disabled `+` button, each
        tab's body a muted "Arrives in slice N" placeholder.
    - With no workspaces, the empty state instead: the pulpo glyph (copy `pulpo:assets/pulpo.svg`), "No
      workspaces", a primary "New workspace" button.
  - `sidebar::render(model: &Model, cx) -> Sidebar`:
    - "+ New workspace" in the header;
    - one `SidebarGroup` per repo (label: repo folder name);
    - rows are `SidebarMenuItem(label)`, `.active` for `current`;
    - the suffix shows "setting up" (muted), "setup failed" (red), "removing" (muted), "remove failed" (red)
      by phase, and a "folder" tag for `Kind::Folder`.
  - main: `application().with_assets(assets::Assets).run(...)`:
    1. `init(cx)`, `cx.set_app_identity("sh.pulpo.desktop", "Pulpo")`, `theme::apply(cx)`;
    2. `open_window(WindowOptions { window_bounds: centered 1280x800, window_min_size: 900x560, ..TitleBar::window_options() }, ...)`;
    3. `client::connect` with a closure that sends into a `smol::channel::unbounded`, drained by a
       `cx.spawn` task calling `Model::apply`.

- [ ] **Step 1: Write the failing tests** (`#[gpui_kit::test]`; no glob import of `gpui_kit::*` in test modules):

```rust
#[gpui_kit::test]
fn applies_pulpo_dark(cx: &mut TestAppContext) {
    cx.update(|cx| { gpui_kit::init(cx); theme::apply(cx);
        assert_eq!(cx.theme().background, gpui_kit::rgb(0x090909).into());
        assert_eq!(cx.theme().primary, gpui_kit::rgb(0x5E6AD2).into()); });
}

#[test]
fn groups_by_repo_newest_first() {
    let m = Model { workspaces: vec![ws(1, "/a"), ws(2, "/b"), ws(3, "/a")], current: None, link: None, connected: true };
    let g: Vec<(PathBuf, Vec<u64>)> = m.groups().into_iter().map(|(r, l)| (r, l.iter().map(|w| w.id).collect())).collect();
    assert_eq!(g, vec![("/a".into(), vec![3, 1]), ("/b".into(), vec![2])]);
}

#[gpui_kit::test]
fn keeps_the_current_workspace_across_updates_and_falls_back(cx: &mut TestAppContext) {
    /* model with [1,2], current Some(2); apply Workspaces [1,2,3] -> current 2; apply Workspaces [1] -> current 1 */
}

#[gpui_kit::test]
fn shows_the_empty_state_without_workspaces(cx: &mut TestAppContext) {
    /* open Shell over an empty Model; window.render_frame(cx); assert window.find("new-workspace").label() == "New workspace" */
}
```

- [ ] **Step 2: Run them.** `cargo test -p pulpo-desktop`. Expected: FAIL to compile.
- [ ] **Step 3: Implement `theme.rs`, `model.rs`, `sidebar.rs`, `shell.rs`, and the GUI path of `main.rs`.**
- [ ] **Step 4: Run them.** `make test`. Expected: PASS.
- [ ] **Step 5: Look at it.** `make run`. A dark window with the empty state appears. A workspace made via a
  test client shows in the sidebar. Screenshot it for the record.
- [ ] **Step 6: Commit.** `git commit -am "Open the window: Pulpo Dark, the sidebar and the empty state"`

---

### Task 9: The New workspace dialog

**Files:**
- Create: `crates/pulpo-desktop/src/new_workspace.rs`
- Modify: `crates/pulpo-desktop/src/shell.rs`, `sidebar.rs` (both "New workspace" buttons open it)

**Interfaces:**
- Consumes: `projects::registered`, `repos::discover`, `Link::send`, `ToServer::Create`.
- Produces: `pub fn open(model: Entity<Model>, window: &mut Window, cx: &mut App)`. It opens a `Dialog` titled
  "New workspace" with:
  - **Repository**: a searchable `Select`. Projects come first, the current workspace's repo on top. Then the
    repos from `repos::discover(home)`, loaded on the background executor and appended when ready. Shown as
    `~/relative` paths.
  - **Kind**: a `RadioGroup::horizontal`, "Isolated" (default) or "In the repo folder".
  - **Name**: an `Input`, placeholder "fix-login". Hidden for "In the repo folder".
  - **Branch**: an `Input`, placeholder "optional, defaults to <user>/<name>". Hidden for "In the repo folder".
  - Footer: Cancel and a primary "Create".

  `on_ok` validates:
  - no repository chosen: "Pick a repository.";
  - Isolated with an empty name: "Name the workspace.".

  On error it shows the message under the field and returns `false`. Otherwise it sends `Create` (branch `None`
  when empty) and returns `true`.

- [ ] **Step 1: Write the failing UI test** (with `client::recorder()` as the model's link):

```rust
#[gpui_kit::test]
fn creates_an_isolated_workspace_from_the_dialog(cx: &mut TestAppContext) {
    /* window with Shell; open the dialog; pick repo "/code/shop" (seed projects file via paths::use_test_root);
       window.click("name", cx); window.input("fix-login", cx); window.click("create", cx) */
    assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Create {
        repo: "/code/shop".into(), name: "fix-login".into(), branch: None, isolated: true }));
}

#[gpui_kit::test]
fn refuses_an_isolated_workspace_without_a_name(cx: &mut TestAppContext) {
    /* pick repo, click create with empty name */
    assert!(sent.lock().unwrap().is_empty());
    assert_eq!(window.find("name-error").label(), "Name the workspace.");
}
```

- [ ] **Step 2: Run them.** `cargo test -p pulpo-desktop new_workspace`. Expected: FAIL.
- [ ] **Step 3: Implement `new_workspace.rs`.** Create the `InputState` and `SelectState` entities before
  `open_dialog`, and capture them in the builder (it re-runs).
- [ ] **Step 4: Run them.** `make test`. Expected: PASS.
- [ ] **Step 5: Look at it.** `make run`. Create an isolated workspace in a real repository and watch it go
  from "setting up" to ready.
- [ ] **Step 6: Commit.** `git commit -am "Create workspaces from a dialog"`

---

### Task 10: Workspace actions: rename, reset database, open in Finder, delete, setup log

**Files:**
- Create: `crates/pulpo-desktop/src/actions.rs`
- Modify: `crates/pulpo-desktop/src/sidebar.rs` (`.context_menu` on each row; a click on "setup failed" opens the
  log)

**Interfaces:**
- Consumes: `worktree::{unsaved, kept_branch}`, `ToServer::{Rename, ResetDatabase, Delete}`.
- Produces:
  - `pub fn rename(ws: &Workspace, model, window, cx)`: a dialog with one `Input` prefilled with the label;
    sends `Rename`.
  - `pub fn reset_database(ws, model, window, cx)`: an `AlertDialog`, "Reset the database of <label>? Its data
    is replaced by a fresh copy of main's."; sends `ResetDatabase`.
  - `pub fn open_in_finder(ws)`: `open <root>`.
  - `pub fn delete(ws, model, window, cx)`: an `AlertDialog` titled "Delete <label>?".
    - The body lists `unsaved(wt)` lines (computed on the background executor before opening) and, when
      `kept_branch(wt)` is `Some(b)`, "The branch <b> is kept.".
    - For a folder workspace: "Its folder stays." only.
    - A danger "Delete" button sends `Delete`.
  - `pub fn show_log(path: &Path, window, cx)`: a wide dialog with the log's last 400 lines in the mono font,
    scrollable, plus an "Open in Console" button (`open -a Console <path>`).
  - Menu items, in order: Rename, Reset database (Isolated only), Open in Finder, separator, Delete.

- [ ] **Step 1: Write the failing UI tests:**

```rust
#[gpui_kit::test]
fn deleting_warns_about_what_would_be_lost(cx: &mut TestAppContext) {
    /* Isolated workspace whose worktree has an uncommitted file (real temp repo via pulpo_server test helpers) */
    /* actions::delete(...); render_frame */
    assert!(window.find("delete-body").label().contains("1 uncommitted change"));
    window.click("confirm-delete", cx);
    assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Delete { id: ws.id }));
}

#[gpui_kit::test]
fn renaming_sends_the_new_label(cx: &mut TestAppContext) {
    /* actions::rename; window.press("cmd-a", cx); window.input("Login bug", cx); window.click("rename-ok", cx) */
    assert_eq!(sent.lock().unwrap().last(), Some(&ToServer::Rename { id: ws.id, label: "Login bug".into() }));
}
```

- [ ] **Step 2: Run them.** `cargo test -p pulpo-desktop actions`. Expected: FAIL.
- [ ] **Step 3: Implement `actions.rs` and the context menu.**
- [ ] **Step 4: Run them.** `make test`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -am "Rename, reset, reveal and delete workspaces from the sidebar"`

---

### Task 11: Keys, menus and where you were

**Files:**
- Create: `crates/pulpo-desktop/src/keys.rs`, `crates/pulpo-desktop/src/layout.rs`
- Modify: `crates/pulpo-desktop/src/main.rs`, `shell.rs`

**Interfaces:**
- Produces:
  - `actions!(pulpo, [NewWorkspace, NextWorkspace, PreviousWorkspace, Quit])` and
    `#[derive(Action)] struct SelectWorkspace(usize)` for ⌘1 to ⌘9.
  - `keys::bind(cx: &mut App)` binds:
    - `cmd-n` NewWorkspace;
    - `cmd-1` to `cmd-9` SelectWorkspace(0..9);
    - `cmd-shift-down` NextWorkspace, `cmd-shift-up` PreviousWorkspace;
    - `cmd-q` Quit.
  - `cx.set_menus`: Pulpo (Quit), Workspace (New workspace, Next, Previous).
  - Workspace order for numbering and stepping = the sidebar's order (`Model::groups` flattened).
  - `layout::Layout { current: Option<u64>, divider: Vec<f32> }` in `state_dir()/layout.json` (via `.tmp`
    rename), with `layout::load() -> Layout` and `layout::save(&Layout)`. Saved when `current` changes or the
    divider is dragged (`h_resizable(...).on_resize`); restored at startup.

- [ ] **Step 1: Write the failing tests:**

```rust
#[gpui_kit::test]
fn command_digits_pick_workspaces_in_sidebar_order(cx: &mut TestAppContext) {
    /* Model with repos /a:[3,1], /b:[2]; dispatch SelectWorkspace(2) */
    assert_eq!(current, Some(2));
    /* dispatch NextWorkspace from 2 */ assert_eq!(current, Some(3)); // wraps to the top
}

#[test]
fn layout_round_trips() {
    pulpo_server::paths::use_test_root(&scratch("layout"));
    layout::save(&Layout { current: Some(4), divider: vec![220., 640., 420.] });
    assert_eq!(layout::load(), Layout { current: Some(4), divider: vec![220., 640., 420.] });
}
```

- [ ] **Step 2: Run them.** `cargo test -p pulpo-desktop keys layout`. Expected: FAIL.
- [ ] **Step 3: Implement `keys.rs` and `layout.rs`, and wire them.**
- [ ] **Step 4: Run them.** `make test`. Expected: PASS.
- [ ] **Step 5: Commit.** `git commit -am "Switch workspaces from the keyboard and reopen where you were"`

---

### Task 12: Pulpo.app bundle and server upgrades from the app

**Files:**
- Create: `packaging/Info.plist`, `crates/pulpo-desktop/src/upgrade.rs`
- Modify: `Makefile` (`bundle`, `install`), `crates/pulpo-desktop/src/model.rs` (check on `Hello`)

**Interfaces:**
- Consumes: `ToClient::Hello { protocol, exe, built, .. }`, `server::built`, `ToServer::Upgrade`.
- Produces:
  - `pub fn should_upgrade(server_exe: &Path, server_built: u64, server_protocol: u32, mine: &Path, mine_built: u64) -> bool`:
    true when both paths resolve to the same file and either `mine_built > server_built` or the protocols
    differ.
  - In `Model::apply`, on `Hello`, when `should_upgrade` is true, send `Upgrade { exe: mine }` once per
    connection. When only the protocol differs and the paths differ, show the toast "Another Pulpo build is
    running the server. Quit it to use this one."
  - `Info.plist`:
    - `CFBundleName` and `CFBundleDisplayName` = `Pulpo`;
    - `CFBundleIdentifier` = `sh.pulpo.desktop`;
    - `CFBundleExecutable` = `pulpo-desktop`;
    - `CFBundlePackageType` = `APPL`;
    - `CFBundleShortVersionString` and `CFBundleVersion` from the crate version (substituted by the Makefile);
    - `LSMinimumSystemVersion` = `15.0`.
  - `make bundle`:
    1. `cargo build --release -p pulpo-desktop`;
    2. assemble `target/Pulpo.app/Contents/{MacOS/pulpo-desktop,Info.plist}`;
    3. `codesign --force --sign - target/Pulpo.app`.
  - `make install`: `bundle`, then copy to `/Applications/Pulpo.app.new` and `mv` it over
    `/Applications/Pulpo.app`. Replace by rename, never by overwriting in place: macOS kills a binary
    overwritten while it runs.

- [ ] **Step 1: Write the failing test:**

```rust
#[test]
fn upgrades_only_its_own_older_server() {
    let me = std::env::current_exe().unwrap();
    assert!(should_upgrade(&me, 10, 1, &me, 20));
    assert!(!should_upgrade(&me, 20, 1, &me, 20));
    assert!(should_upgrade(&me, 20, 0, &me, 20));
    assert!(!should_upgrade(Path::new("/elsewhere/pulpo-desktop"), 10, 1, &me, 20));
}
```

- [ ] **Step 2: Run it.** `cargo test -p pulpo-desktop upgrade`. Expected: FAIL.
- [ ] **Step 3: Implement `upgrade.rs`, the `Hello` check, `Info.plist` and the Makefile targets.**
- [ ] **Step 4: Run it.** `make test`. Expected: PASS.
- [ ] **Step 5: Verify by hand.**
  1. `make install` and open Pulpo from /Applications. Create a workspace.
  2. Change a visible string, `make install` again, and reopen.
  3. The workspace is still there, and `ps` shows the same server pid.
- [ ] **Step 6: Commit.** `git commit -am "Build Pulpo.app and upgrade its server in place"`
