mod common;

use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use pulpo_server::proto::{self, ChatInfo, ChatStatus, PullInfo, SelectKind, ToClient, ToServer};
use pulpo_server::transcript::Entry;
use pulpo_server::workspaces::{Kind, Phase, Workspace};

#[test]
fn lists_workspaces_on_hello_and_exits_when_idle() {
    let state = common::state();
    let mut server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    assert!(matches!(conn.until(|m| matches!(m, ToClient::Hello { .. })), ToClient::Hello { protocol: proto::PROTOCOL, .. }));
    assert_eq!(conn.until(|m| matches!(m, ToClient::Workspaces { .. })), ToClient::Workspaces { list: vec![] });
    drop(conn);
    assert!(server.wait().unwrap().success());
    assert!(!common::sock(&state).exists());
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn two_launches_share_one_server() {
    let state = common::state();
    let mut servers = [common::serve(&state), common::serve(&state)];
    let mut conn = common::Conn::open(&common::sock(&state));
    let ToClient::Hello { pid, .. } = conn.until(|m| matches!(m, ToClient::Hello { .. })) else { unreachable!() };
    let started = Instant::now();
    let exited = loop {
        let exited: Vec<usize> = (0..2).filter(|&i| servers[i].try_wait().unwrap().is_some()).collect();
        if !exited.is_empty() || started.elapsed() > Duration::from_secs(5) {
            break exited;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(exited.len(), 1);
    let (gone, kept) = (exited[0], 1 - exited[0]);
    assert!(servers[gone].wait().unwrap().success());
    assert_eq!(pid, servers[kept].id());
    drop(conn);
    assert!(servers[kept].wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&state);
}

fn settings(state: &Path, text: &str) {
    std::fs::create_dir_all(state.join("config/pulpo-desktop/repos")).unwrap();
    std::fs::write(state.join("config/pulpo-desktop/repos/shop.toml"), text).unwrap();
}

fn wait_for(conn: &mut common::Conn, pred: impl Fn(&Workspace) -> bool) -> Workspace {
    let ToClient::Workspaces { list } = conn.until(|m| matches!(m, ToClient::Workspaces { list } if list.iter().any(&pred))) else { unreachable!() };
    list.into_iter().find(|w| pred(w)).unwrap()
}

fn wait_for_none(conn: &mut common::Conn) {
    conn.until(|m| matches!(m, ToClient::Workspaces { list } if list.is_empty()));
}

fn create(conn: &mut common::Conn, repo: &Path, name: &str) {
    conn.send(&ToServer::Create { repo: repo.to_path_buf(), name: name.into(), branch: None, isolated: true, agent: None });
}

fn stop(mut server: Child, conn: common::Conn, state: &Path) {
    drop(conn);
    assert!(server.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(state);
}

#[test]
fn creates_sets_up_and_removes_an_isolated_workspace() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo seeded\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| w.phase == Phase::Ready && w.kind == Kind::Isolated);
    assert!(ws.root.starts_with(state.join("home/.pulpo-desktop/workspaces/shop")));
    assert!(ws.root.is_dir());
    let log = state.join(format!("state/pulpo-desktop/logs/setup-{}.log", ws.worktree.as_ref().unwrap().project));
    assert!(std::fs::read_to_string(log).unwrap().contains("seeded"));
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut conn);
    assert!(!ws.root.exists());
    stop(server, conn, &state);
}

#[test]
fn a_failing_setup_says_so_and_keeps_its_log() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo exit 3 >&2; exit 3\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| matches!(w.phase, Phase::SetupFailed { .. }));
    let Phase::SetupFailed { log } = ws.phase else { unreachable!() };
    let text = std::fs::read_to_string(log).unwrap();
    assert!(text.contains("exit 3") && text.contains("✗"), "{text}");
    stop(server, conn, &state);
}

#[test]
fn the_agent_starts_while_the_setup_runs_and_stops_when_it_fails() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    common::agents_toml(&state, &[]);
    settings(&state, "setup = \"sleep 3; exit 3\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let mut phase = None;
    let phase_when_ready = loop {
        match conn.until(|m| matches!(m, ToClient::Workspaces { .. } | ToClient::Chats { .. })) {
            ToClient::Workspaces { list } => phase = list.first().map(|w| w.phase.clone()),
            ToClient::Chats { list, .. } if list.iter().any(|c| c.status == ChatStatus::Quiet) => break phase,
            _ => {}
        }
    };
    assert!(matches!(phase_when_ready, Some(Phase::SettingUp { .. })), "{phase_when_ready:?}");
    wait_for(&mut conn, |w| matches!(w.phase, Phase::SetupFailed { .. }));
    conn.until(|m| matches!(m, ToClient::Chats { list, .. } if list.is_empty()));
    stop(server, conn, &state);
}

#[test]
fn refuses_a_repository_without_commits() {
    let state = common::state();
    let empty = state.join("code/empty");
    std::fs::create_dir_all(&empty).unwrap();
    common::git(&empty, &["init"]);
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &empty, "x");
    let ToClient::Error { message } = conn.until(|m| matches!(m, ToClient::Error { .. })) else { unreachable!() };
    assert!(message.contains("no commit yet"), "{message}");
    let mut other = common::Conn::open(&common::sock(&state));
    assert_eq!(other.until(|m| matches!(m, ToClient::Workspaces { .. })), ToClient::Workspaces { list: vec![] });
    assert!(!state.join("config/pulpo-desktop/projects").exists());
    drop(other);
    stop(server, conn, &state);
}

#[test]
fn deletes_a_workspace_whose_folder_is_already_gone() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo seeded\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| w.phase == Phase::Ready);
    std::fs::remove_dir_all(&ws.root).unwrap();
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut conn);
    assert!(!common::git_out(&repo, &["worktree", "list"]).contains("one"));
    stop(server, conn, &state);
}

#[test]
fn a_failing_removal_says_so_and_keeps_the_workspace() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo seeded\"\nteardown = \"exit 4\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| w.phase == Phase::Ready);
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for(&mut conn, |w| matches!(w.phase, Phase::Removing { .. }));
    let failed = wait_for(&mut conn, |w| matches!(w.phase, Phase::RemoveFailed { .. }));
    let Phase::RemoveFailed { log } = failed.phase else { unreachable!() };
    assert!(std::fs::read_to_string(log).unwrap().contains("Stopped before deleting"));
    assert!(ws.root.is_dir());
    stop(server, conn, &state);
}

#[test]
fn folder_workspaces_come_and_go_without_touching_the_repo() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    conn.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false, agent: None });
    let ws = wait_for(&mut conn, |w| w.kind == Kind::Folder);
    assert_eq!(ws.root, repo);
    conn.send(&ToServer::Rename { id: ws.id, label: "Questions".into() });
    conn.until(|m| matches!(m, ToClient::Workspaces { list } if list[0].label == "Questions"));
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut conn);
    assert!(repo.join(".git").is_dir());
    stop(server, conn, &state);
}

#[test]
fn every_app_sees_a_change_made_from_another() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    let server = common::serve(&state);
    let mut a = common::Conn::open(&common::sock(&state));
    let mut b = common::Conn::open(&common::sock(&state));
    assert_eq!(b.until(|m| matches!(m, ToClient::Workspaces { .. })), ToClient::Workspaces { list: vec![] });
    a.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false, agent: None });
    let ws = wait_for(&mut b, |w| w.kind == Kind::Folder);
    a.send(&ToServer::Rename { id: ws.id, label: "Questions".into() });
    wait_for(&mut b, |w| w.label == "Questions");
    drop(b);
    stop(server, a, &state);
}

#[test]
fn waits_for_its_scripts_before_exiting_when_idle() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"sleep 2\"\n");
    let mut server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    wait_for(&mut conn, |w| matches!(w.phase, Phase::SettingUp { .. }));
    let started = Instant::now();
    drop(conn);
    assert!(server.wait().unwrap().success());
    assert!(started.elapsed() >= Duration::from_secs(2));
    let list: Vec<Workspace> = serde_json::from_slice(&std::fs::read(state.join("state/pulpo-desktop/workspaces.json")).unwrap()).unwrap();
    assert_eq!(list[0].phase, Phase::Ready);
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn settles_a_setup_that_ended_while_no_server_ran() {
    let state = common::state();
    let log = state.join("setup.log");
    std::fs::write(&log, "\u{1b}[1;32m✓ Workspace one is ready\u{1b}[0m\n").unwrap();
    let ws = Workspace { id: 1, label: "one".into(), repo: state.clone(), root: state.clone(), kind: Kind::Folder, phase: Phase::SettingUp { pid: 999_999, log }, worktree: None };
    std::fs::create_dir_all(state.join("state/pulpo-desktop")).unwrap();
    std::fs::write(state.join("state/pulpo-desktop/workspaces.json"), serde_json::to_vec(&[ws]).unwrap()).unwrap();
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    let ToClient::Workspaces { list } = conn.until(|m| matches!(m, ToClient::Workspaces { .. })) else { unreachable!() };
    assert_eq!(list[0].phase, Phase::Ready);
    stop(server, conn, &state);
}

#[test]
fn deleting_a_workspace_stops_its_setup_first() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    let marker = state.join("woke");
    settings(&state, &format!("setup = \"sleep 3; touch {}\"\n", marker.display()));
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| matches!(w.phase, Phase::SettingUp { .. }));
    let started = Instant::now();
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut conn);
    assert!(!ws.root.exists());
    std::thread::sleep(Duration::from_secs(6).saturating_sub(started.elapsed()));
    assert!(!marker.exists(), "the setup kept running after the delete");
    stop(server, conn, &state);
}

#[test]
fn an_upgrade_keeps_the_server_and_a_running_setup() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"sleep 2; echo done\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    let ToClient::Hello { pid, .. } = conn.until(|m| matches!(m, ToClient::Hello { .. })) else { unreachable!() };
    create(&mut conn, &repo, "one");
    wait_for(&mut conn, |w| matches!(w.phase, Phase::SettingUp { .. }));
    conn.send(&ToServer::Upgrade { exe: common::newer_build(&state) });
    conn.hung_up();
    let mut again = common::Conn::open(&common::sock(&state));
    assert!(matches!(again.until(|m| matches!(m, ToClient::Hello { .. })), ToClient::Hello { pid: p, .. } if p == pid));
    assert!(!state.join("state/pulpo-desktop/server/upgrade.json").exists());
    assert!(std::fs::read_to_string(state.join("server.log")).unwrap().contains("1 script(s) kept"));
    wait_for(&mut again, |w| w.phase == Phase::Ready);
    stop(server, again, &state);
}

#[test]
fn a_failing_upgrade_says_so_and_carries_on() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"sleep 1\"\n");
    let mut server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    wait_for(&mut conn, |w| matches!(w.phase, Phase::SettingUp { .. }));
    common::tool(&state, "broken", "exit 1");
    conn.send(&ToServer::Upgrade { exe: state.join("broken") });
    let ToClient::Error { message } = conn.until(|m| matches!(m, ToClient::Error { .. })) else { unreachable!() };
    assert!(message.contains("could not upgrade"), "{message}");
    assert!(server.try_wait().unwrap().is_none());
    assert!(!state.join("state/pulpo-desktop/server/upgrade.json").exists());
    conn.send(&ToServer::Hello { protocol: proto::PROTOCOL });
    assert!(matches!(conn.until(|m| matches!(m, ToClient::Hello { .. })), ToClient::Hello { pid, .. } if pid == server.id()));
    wait_for(&mut conn, |w| w.phase == Phase::Ready);
    stop(server, conn, &state);
}

#[test]
fn scripts_find_the_login_shells_tools_when_the_server_has_a_bare_path() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"docker version\"\n");
    common::tool(&state.join("login-bin"), "docker", "echo fake docker 1.0");
    let server = common::serve_with_path(&state, "/usr/bin:/bin");
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| matches!(w.phase, Phase::Ready | Phase::SetupFailed { .. }));
    let log = state.join(format!("state/pulpo-desktop/logs/setup-{}.log", ws.worktree.as_ref().unwrap().project));
    let text = std::fs::read_to_string(log).unwrap();
    assert_eq!(ws.phase, Phase::Ready, "{text}");
    assert!(text.contains("fake docker 1.0"), "{text}");
    stop(server, conn, &state);
}

#[test]
fn a_new_workspace_shows_at_once_while_git_works_without_holding_up_others() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo seeded\"\n");
    common::tool(&repo.join(".git/hooks"), "post-checkout", "sleep 3");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    conn.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false, agent: None });
    let folder = wait_for(&mut conn, |w| w.kind == Kind::Folder);
    let started = Instant::now();
    create(&mut conn, &repo, "one");
    let creating = wait_for(&mut conn, |w| matches!(w.phase, Phase::Creating { .. }));
    assert_eq!(creating.label, "one");
    conn.send(&ToServer::Rename { id: folder.id, label: "Questions".into() });
    wait_for(&mut conn, |w| w.label == "Questions");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    let ready = wait_for(&mut conn, |w| w.id == creating.id && w.phase == Phase::Ready);
    assert!(started.elapsed() >= Duration::from_secs(3) && ready.root.is_dir());
    stop(server, conn, &state);
}

fn crash(mut server: Child, mut conn: common::Conn, state: &Path) -> (Child, common::Conn) {
    server.kill().unwrap();
    server.wait().unwrap();
    conn.hung_up();
    let server = common::serve(state);
    (server, common::Conn::open(&common::sock(state)))
}

#[test]
fn a_setup_that_outlives_its_server_is_decided_once_it_ends() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"sleep 2; echo slept\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| matches!(w.phase, Phase::SettingUp { .. }));
    let (server, mut conn) = crash(server, conn, &state);
    let ToClient::Workspaces { list } = conn.until(|m| matches!(m, ToClient::Workspaces { .. })) else { unreachable!() };
    assert!(matches!(list[0].phase, Phase::SettingUp { .. }), "{:?}", list[0].phase);
    wait_for(&mut conn, |w| w.id == ws.id && w.phase == Phase::Ready);
    stop(server, conn, &state);
}

#[test]
fn deleting_a_setup_that_outlived_its_server_stops_it() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    let marker = state.join("woke");
    settings(&state, &format!("setup = \"sleep 3; touch {}\"\n", marker.display()));
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| matches!(w.phase, Phase::SettingUp { .. }));
    let started = Instant::now();
    let (server, mut conn) = crash(server, conn, &state);
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut conn);
    assert!(!ws.root.exists());
    std::thread::sleep(Duration::from_secs(6).saturating_sub(started.elapsed()));
    assert!(!marker.exists(), "the setup kept running after the delete");
    stop(server, conn, &state);
}

#[test]
fn deletes_a_workspace_whose_repository_is_gone() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo seeded\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| w.phase == Phase::Ready);
    std::fs::remove_dir_all(&repo).unwrap();
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut conn);
    assert!(!ws.root.exists());
    assert!(state.join("home/.pulpo-desktop/workspaces/shop").is_dir());
    stop(server, conn, &state);
}

fn folder(conn: &mut common::Conn, state: &Path) -> Workspace {
    let repo = state.join("code/shop");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "-q"]);
    conn.send(&ToServer::Create { repo, name: String::new(), branch: None, isolated: false, agent: None });
    wait_for(conn, |w| w.kind == Kind::Folder)
}

fn spawn(conn: &mut common::Conn, workspace: u64) -> u32 {
    spawn_wide(conn, workspace, 40)
}

fn spawn_wide(conn: &mut common::Conn, workspace: u64, cols: u16) -> u32 {
    conn.send(&ToServer::Spawn { workspace, rows: 10, cols });
    let ToClient::Spawned { id, .. } = conn.until(|m| matches!(m, ToClient::Spawned { workspace: w, .. } if *w == workspace)) else { unreachable!() };
    conn.send(&ToServer::Watch { ids: vec![id] });
    id
}

fn terminals_gone(conn: &mut common::Conn, ids: &[u32]) {
    conn.until(|m| matches!(m, ToClient::Terminals { list } if !list.iter().any(|t| ids.contains(&t.id))));
}

fn close(conn: &mut common::Conn, ids: &[u32]) {
    for &id in ids {
        conn.send(&ToServer::Close { id });
    }
    terminals_gone(conn, ids);
}

fn prompt(screen: &pulpo_server::screen::Screen) -> bool {
    common::text(screen).lines().any(|l| l.trim_end() == "pulpo$")
}

#[test]
fn runs_a_shell_in_the_workspace_and_streams_its_screen() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    conn.send(&ToServer::Spawn { workspace: ws.id, rows: 10, cols: 40 });
    let ToClient::Terminals { list } = conn.until(|m| matches!(m, ToClient::Terminals { list } if !list.is_empty())) else { unreachable!() };
    let ToClient::Spawned { id, .. } = conn.until(|m| matches!(m, ToClient::Spawned { .. })) else { unreachable!() };
    conn.send(&ToServer::Watch { ids: vec![id] });
    assert_eq!((list[0].id, list[0].workspace, &list[0].cwd, &list[0].tag), (id, ws.id, &ws.root, &format!("{}-{id}", server.id())));
    conn.input(id, b"echo pulpo-$((40+2)) $(basename $PWD)\r");
    let screen = conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).contains("pulpo-42"));
    assert!(common::text(&screen).contains("pulpo-42 shop"), "{}", common::text(&screen));
    conn.input(id, b"exit\r");
    terminals_gone(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn a_flood_of_output_stays_bounded_and_stops_on_ctrl_c() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.screen_until(id, Duration::from_secs(5), prompt);
    conn.input(id, b"yes\r");
    let started = Instant::now();
    let mut frames = 0;
    while started.elapsed() < Duration::from_secs(3) {
        if let common::Got::Screen(i, _) = conn.next()
            && i == id
        {
            frames += 1;
        }
    }
    let rss = std::process::Command::new("ps").args(["-o", "rss=", "-p", &server.id().to_string()]).output().unwrap();
    let kb: u64 = String::from_utf8_lossy(&rss.stdout).trim().parse().unwrap();
    assert!((10..=3 * 70).contains(&frames), "{frames} frames in 3 s");
    assert!(kb < 200 * 1024, "the server grew to {} MB", kb / 1024);
    conn.input(id, b"\x03");
    conn.screen_until(id, Duration::from_secs(5), prompt);
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn closing_escalates_until_the_program_is_gone() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.input(id, b"trap '' INT; sleep 1000\r");
    let running = || std::process::Command::new("pgrep").args(["-f", "sleep 1000"]).output().unwrap().status.success();
    let started = Instant::now();
    while !running() {
        assert!(started.elapsed() < Duration::from_secs(5), "sleep never started");
        std::thread::sleep(Duration::from_millis(50));
    }
    let started = Instant::now();
    close(&mut conn, &[id]);
    assert!(started.elapsed() < Duration::from_secs(25), "{:?}", started.elapsed());
    assert!(!running(), "sleep 1000 outlived its terminal");
    stop(server, conn, &state);
}

#[test]
fn a_reconnected_app_gets_the_current_screen() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.input(id, b"for i in $(seq 1 50); do echo line$i; sleep 0.05; done\r");
    std::thread::sleep(Duration::from_millis(500));
    drop(conn);
    let mut conn = common::Conn::open(&common::sock(&state));
    conn.until(|m| matches!(m, ToClient::Terminals { list } if list.iter().any(|t| t.id == id)));
    conn.send(&ToServer::Watch { ids: vec![id] });
    let common::Got::Screen(i, first) = (loop {
        if let got @ common::Got::Screen(..) = conn.next() {
            break got;
        }
    }) else { unreachable!() };
    assert!(i == id && first.full);
    assert!(common::text(&first).contains("line"), "{}", common::text(&first));
    conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).lines().any(|l| l.trim_end() == "line50"));
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn deleting_a_workspace_closes_its_terminals_first() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.send(&ToServer::Delete { id: ws.id });
    terminals_gone(&mut conn, &[id]);
    wait_for_none(&mut conn);
    stop(server, conn, &state);
}

fn rss_mb(server: &Child) -> u64 {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &server.id().to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().unwrap() / 1024
}

#[test]
fn an_app_that_stops_reading_is_dropped_before_the_server_grows() {
    use std::io::{Read, Write};
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    conn.send(&ToServer::Spawn { workspace: ws.id, rows: 50, cols: 200 });
    let ToClient::Spawned { id, .. } = conn.until(|m| matches!(m, ToClient::Spawned { .. })) else { unreachable!() };
    let mut stalled = std::os::unix::net::UnixStream::connect(common::sock(&state)).unwrap();
    stalled.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    stalled.write_all(&proto::encode(&ToServer::Hello { protocol: proto::PROTOCOL })).unwrap();
    stalled.write_all(&proto::encode(&ToServer::Watch { ids: vec![id] })).unwrap();
    conn.input(id, b"yes \"$(printf '\\033[31mx\\033[32my%.0s' $(seq 1 100))\"\r");
    let started = Instant::now();
    let mut peak = 0;
    while started.elapsed() < Duration::from_secs(6) {
        peak = peak.max(rss_mb(&server));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(peak < 200, "the server grew to {peak} MB");
    let (started, mut buf) = (Instant::now(), vec![0u8; 1 << 16]);
    loop {
        match stalled.read(&mut buf) {
            Ok(0) => break,
            Ok(_) => assert!(started.elapsed() < Duration::from_secs(10), "the stalled app was never dropped"),
            Err(e) => {
                assert_ne!(e.kind(), std::io::ErrorKind::WouldBlock, "the stalled app was never dropped");
                break;
            }
        }
    }
    conn.input(id, b"\x03");
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn scrolls_into_history_and_back_on_input() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.screen_until(id, Duration::from_secs(5), prompt);
    conn.input(id, b"seq 1 100\r");
    conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).lines().any(|l| l.trim_end() == "100") && prompt(s));
    conn.send(&ToServer::Scroll { id, delta: 30 });
    let screen = conn.screen_until(id, Duration::from_secs(5), |s| s.display_offset == 30);
    let shown = common::text(&screen);
    assert!(screen.full && screen.history > 30 && !shown.contains("100") && !prompt(&screen), "{shown}");
    assert!(shown.lines().any(|l| l.trim().parse::<u32>().is_ok_and(|n| n < 100)), "{shown}");
    conn.input(id, b"echo back\r");
    let screen = conn.screen_until(id, Duration::from_secs(5), |s| s.display_offset == 0);
    assert!(prompt(&screen) || common::text(&screen).contains("back"));
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn copies_the_selected_text() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.screen_until(id, Duration::from_secs(5), prompt);
    conn.send(&ToServer::Copy { id });
    assert_eq!(conn.until(|m| matches!(m, ToClient::Copied { .. })), ToClient::Copied { id, text: String::new() });
    conn.input(id, b"echo alpha beta\r");
    let screen = conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).lines().any(|l| l.trim_end() == "alpha beta") && prompt(s));
    let row = common::text(&screen).lines().position(|l| l.trim_end() == "alpha beta").unwrap() as i32;
    conn.send(&ToServer::Select { id, kind: SelectKind::Word, start: (row, 7), end: (row, 7) });
    let screen = conn.screen_until(id, Duration::from_secs(5), |s| !s.selection.is_empty());
    assert_eq!(screen.selection, [(row as u16, 6, 9)]);
    conn.send(&ToServer::Copy { id });
    assert_eq!(conn.until(|m| matches!(m, ToClient::Copied { .. })), ToClient::Copied { id, text: "beta".into() });
    conn.send(&ToServer::Select { id, kind: SelectKind::Line, start: (row, 2), end: (row, 2) });
    conn.screen_until(id, Duration::from_secs(5), |s| !s.selection.is_empty());
    conn.send(&ToServer::Copy { id });
    assert_eq!(conn.until(|m| matches!(m, ToClient::Copied { .. })), ToClient::Copied { id, text: "alpha beta\n".into() });
    let typed = common::text(&screen).lines().nth(row as usize - 1).unwrap().find("echo").unwrap() as u16;
    for (start, end, text) in [
        ((row, 0), (row, 6), "alpha b"),
        ((row, 6), (row, 0), "alpha b"),
        ((row, 1), (row, 0), "al"),
        ((row, 4), (row - 1, typed), "echo alpha beta\nalpha"),
    ] {
        conn.send(&ToServer::Select { id, kind: SelectKind::Simple, start, end });
        conn.send(&ToServer::Copy { id });
        assert_eq!(conn.until(|m| matches!(m, ToClient::Copied { .. })), ToClient::Copied { id, text: text.into() }, "{start:?} to {end:?}");
    }
    conn.send(&ToServer::ClearSelection { id });
    conn.screen_until(id, Duration::from_secs(5), |s| s.selection.is_empty());
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn a_program_copies_to_the_watching_apps() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.screen_until(id, Duration::from_secs(5), prompt);
    conn.input(id, b"printf '\\033]52;c;aGk=\\007'\r");
    assert_eq!(conn.until(|m| matches!(m, ToClient::Copied { .. })), ToClient::Copied { id, text: "hi".into() });
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn hostile_scroll_and_select_numbers_leave_the_server_alive() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.screen_until(id, Duration::from_secs(5), prompt);
    conn.input(id, b"seq 1 100\r");
    conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).lines().any(|l| l.trim_end() == "100") && prompt(s));
    conn.send(&ToServer::Scroll { id, delta: 30 });
    conn.screen_until(id, Duration::from_secs(5), |s| s.display_offset == 30);
    for delta in [i32::MAX, i32::MIN, i32::MAX] {
        conn.send(&ToServer::Scroll { id, delta });
        let screen = conn.screen_until(id, Duration::from_secs(5), |_| true);
        assert!(screen.display_offset <= screen.history);
    }
    conn.send(&ToServer::Scroll { id, delta: i32::MIN });
    conn.send(&ToServer::Scroll { id, delta: 30 });
    conn.screen_until(id, Duration::from_secs(5), |s| s.display_offset == 30);
    for (start, end) in [((i32::MIN, 0), (i32::MAX, 5)), ((i32::MAX, 0), (i32::MIN, 5))] {
        conn.send(&ToServer::Select { id, kind: SelectKind::Simple, start, end });
        conn.send(&ToServer::Copy { id });
        conn.until(|m| matches!(m, ToClient::Copied { .. }));
    }
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn a_huge_size_is_clamped_and_leaves_the_server_alive() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    conn.send(&ToServer::Spawn { workspace: ws.id, rows: u16::MAX, cols: 0 });
    let ToClient::Spawned { id, .. } = conn.until(|m| matches!(m, ToClient::Spawned { .. })) else { unreachable!() };
    conn.send(&ToServer::Watch { ids: vec![id] });
    conn.screen_until(id, Duration::from_secs(5), |s| (s.rows, s.cols) == (1000, 1));
    conn.send(&ToServer::Resize { id, rows: u16::MAX, cols: u16::MAX });
    conn.screen_until(id, Duration::from_secs(10), |s| (s.rows, s.cols) == (1000, 2000));
    conn.send(&ToServer::Resize { id, rows: 10, cols: 40 });
    run_in_shell(&mut conn, id, "stty size", "10 40");
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

fn run_in_shell(conn: &mut common::Conn, id: u32, command: &str, done: &str) -> String {
    conn.input(id, format!("{command}\r").as_bytes());
    let screen = conn.screen_until(id, Duration::from_secs(10), |s| common::text(s).lines().any(|l| l.starts_with(done)));
    common::text(&screen)
}

#[test]
fn an_isolated_workspace_shell_has_its_ports_and_compose_project() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"true\"\n");
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| w.phase == Phase::Ready && w.kind == Kind::Isolated);
    let wt = ws.worktree.clone().unwrap();
    let id = spawn_wide(&mut conn, ws.id, 200);
    let text = run_in_shell(&mut conn, id, "echo env:$PULPO_PORT:$COMPOSE_PROJECT_NAME:$PULPO_WORKSPACE_NAME:$TERM:$COLORTERM:${TERM_PROGRAM-unset}", "env:");
    let expected = format!("env:{}:{}:{}:xterm-256color:truecolor:unset", wt.port.unwrap(), wt.project, wt.name);
    assert!(text.lines().any(|l| l.trim_end() == expected), "{text}");
    close(&mut conn, &[id]);
    conn.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut conn);
    stop(server, conn, &state);
}

#[test]
fn a_folder_workspace_shell_has_no_workspace_variables() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn_wide(&mut conn, ws.id, 200);
    let text = run_in_shell(&mut conn, id, "echo env:${PULPO_PORT-none}:${COMPOSE_PROJECT_NAME-none}:${PULPO_WORKSPACE_NAME-none}:$TERM:$PULPO_DESKTOP_TAB", "env:");
    let expected = format!("env:none:none:none:xterm-256color:{}-{id}", server.id());
    assert!(text.lines().any(|l| l.trim_end() == expected), "{text}");
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn a_server_started_inside_a_terminal_uses_the_nested_folder() {
    let state = common::state();
    let nested = state.join("state/pulpo-desktop/server-nested");
    let mut server = common::serve_command(&state, &std::env::var("PATH").unwrap_or_default()).env("PULPO_DESKTOP_TAB", "1-1").spawn().unwrap();
    let _kill = common::KillOnPanic(server.id());
    let conn = common::Conn::open(&nested.join("sock"));
    assert!(!state.join("state/pulpo-desktop/server").exists());
    drop(conn);
    assert!(server.wait().unwrap().success());
    let _ = std::fs::remove_dir_all(&state);
}

#[test]
fn a_nested_server_leaves_the_workspaces_phases_to_the_main_one() {
    let state = common::state();
    let log = state.join("setup.log");
    std::fs::write(&log, "\u{1b}[1;32m✓ Workspace one is ready\u{1b}[0m\n").unwrap();
    let ws = Workspace { id: 1, label: "one".into(), repo: state.clone(), root: state.clone(), kind: Kind::Folder, phase: Phase::SettingUp { pid: 999_999, log }, worktree: None };
    std::fs::create_dir_all(state.join("state/pulpo-desktop")).unwrap();
    std::fs::write(state.join("state/pulpo-desktop/workspaces.json"), serde_json::to_vec(&[ws]).unwrap()).unwrap();
    let server = common::serve_command(&state, &std::env::var("PATH").unwrap_or_default()).env("PULPO_DESKTOP_TAB", "1-1").spawn().unwrap();
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&state.join("state/pulpo-desktop/server-nested/sock"));
    let ToClient::Workspaces { list } = conn.until(|m| matches!(m, ToClient::Workspaces { .. })) else { unreachable!() };
    assert!(matches!(list[0].phase, Phase::SettingUp { .. }), "{:?}", list[0].phase);
    std::thread::sleep(Duration::from_secs(1));
    let mut other = common::Conn::open(&state.join("state/pulpo-desktop/server-nested/sock"));
    let ToClient::Workspaces { list } = other.until(|m| matches!(m, ToClient::Workspaces { .. })) else { unreachable!() };
    assert!(matches!(list[0].phase, Phase::SettingUp { .. }), "{:?}", list[0].phase);
    drop(other);
    stop(server, conn, &state);
}

fn reconnect_to(conn: &mut common::Conn, server: &Child, id: u32) -> pulpo_server::screen::Screen {
    assert!(matches!(conn.until(|m| matches!(m, ToClient::Hello { .. })), ToClient::Hello { pid, .. } if pid == server.id()));
    conn.until(|m| matches!(m, ToClient::Terminals { list } if list.iter().any(|t| t.id == id)));
    conn.send(&ToServer::Watch { ids: vec![id] });
    conn.screen_until(id, Duration::from_secs(5), |s| s.full)
}

fn buffer_files(state: &Path) -> Vec<std::path::PathBuf> {
    let dir = state.join("state/pulpo-desktop/server");
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "buffer")).collect()
}

#[test]
fn keeps_terminals_and_their_screen_across_an_upgrade() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    run_in_shell(&mut conn, id, "echo before-upgrade", "before-upgrade");
    common::upgrade(&mut conn, &state);
    let first = reconnect_to(&mut conn, &server, id);
    assert!(common::text(&first).lines().any(|l| l.trim_end() == "before-upgrade"), "{}", common::text(&first));
    run_in_shell(&mut conn, id, "echo after", "after");
    assert_eq!(buffer_files(&state), Vec::<std::path::PathBuf>::new());
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn a_full_screen_program_redraws_after_an_upgrade() {
    let state = common::state();
    common::tool(&state.join("bin"), "show", "trap 'printf \"\\033[2J\\033[5;5Hredrawn\"' WINCH\nprintf '\\033[?1049h\\033[2J\\033[5;5Hfull-screen'\nwhile :; do sleep 0.1; done");
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.input(id, b"show\r");
    conn.screen_until(id, Duration::from_secs(5), |s| s.modes.alt_screen && common::text(s).contains("full-screen"));
    common::upgrade(&mut conn, &state);
    reconnect_to(&mut conn, &server, id);
    conn.screen_until(id, Duration::from_secs(5), |s| s.modes.alt_screen && common::text(s).contains("redrawn"));
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn refuses_an_upgrade_to_the_build_it_runs() {
    let state = common::state();
    let mut server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    run_in_shell(&mut conn, id, "echo before", "before");
    conn.send(&ToServer::Upgrade { exe: env!("CARGO_BIN_EXE_pulpo-desktop").into() });
    let ToClient::Error { message } = conn.until(|m| matches!(m, ToClient::Error { .. })) else { unreachable!() };
    assert!(message.contains("already running this build or newer"), "{message}");
    assert!(server.try_wait().unwrap().is_none());
    conn.send(&ToServer::Hello { protocol: proto::PROTOCOL });
    assert!(matches!(conn.until(|m| matches!(m, ToClient::Hello { .. })), ToClient::Hello { pid, .. } if pid == server.id()));
    run_in_shell(&mut conn, id, "echo after", "after");
    assert!(!std::fs::read_to_string(state.join("server.log")).unwrap().lines().any(|l| l.starts_with("upgrading to")));
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn keeps_terminal_modes_set_long_before_an_upgrade() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.screen_until(id, Duration::from_secs(5), prompt);
    conn.input(id, b"printf '\\033[?2004h'; head -c 5000000 /dev/zero | tr '\\0' x; echo; echo flood''ed\r");
    conn.screen_until(id, Duration::from_secs(30), |s| s.modes.bracketed_paste && common::text(s).lines().any(|l| l.trim_end() == "flooded"));
    common::upgrade(&mut conn, &state);
    let first = reconnect_to(&mut conn, &server, id);
    assert!(first.modes.bracketed_paste);
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn a_failing_upgrade_keeps_its_terminals_reading() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    run_in_shell(&mut conn, id, "echo before", "before");
    common::tool(&state, "broken", "exit 1");
    conn.send(&ToServer::Upgrade { exe: state.join("broken") });
    let ToClient::Error { message } = conn.until(|m| matches!(m, ToClient::Error { .. })) else { unreachable!() };
    assert!(message.contains("could not upgrade"), "{message}");
    run_in_shell(&mut conn, id, "echo after-failure", "after-failure");
    assert_eq!(buffer_files(&state), Vec::<std::path::PathBuf>::new());
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn the_login_shell_of_an_upgraded_server_holds_no_terminal() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    run_in_shell(&mut conn, id, "echo before-upgrade", "before-upgrade");
    let fds = state.join("fds");
    common::tool(&state, "login-shell", &format!("ls /dev/fd > {}\nexec /bin/sh -c \"$4\"", fds.display()));
    common::upgrade(&mut conn, &state);
    reconnect_to(&mut conn, &server, id);
    let clean = std::process::Command::new("/bin/sh").args(["-c", "ls /dev/fd"]).stdin(std::process::Stdio::null()).stderr(std::process::Stdio::null()).output().unwrap();
    assert_eq!(std::fs::read_to_string(&fds).unwrap(), String::from_utf8(clean.stdout).unwrap());
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn a_fresh_start_removes_buffer_files_left_by_an_upgrade() {
    let state = common::state();
    let stale = state.join("state/pulpo-desktop/server/terminal-9.buffer");
    std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
    std::fs::write(&stale, "old screen").unwrap();
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    conn.until(|m| matches!(m, ToClient::Hello { .. }));
    assert!(!stale.exists());
    stop(server, conn, &state);
}

fn terminals(conn: &mut common::Conn, count: usize) -> Vec<pulpo_server::proto::TermInfo> {
    let ToClient::Terminals { list } = conn.until(|m| matches!(m, ToClient::Terminals { list } if list.len() == count)) else { unreachable!() };
    list
}

#[test]
fn reopens_shells_after_the_server_restarts() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let ids = [spawn(&mut conn, ws.id), spawn(&mut conn, ws.id), spawn(&mut conn, ws.id)];
    close(&mut conn, &ids[2..]);
    let before = terminals(&mut common::Conn::open(&common::sock(&state)), 2);
    let (server, mut conn) = crash(server, conn, &state);
    let _kill = common::KillOnPanic(server.id());
    let mut after = terminals(&mut conn, 2);
    let mut before = before;
    before.sort_by(|a, b| a.tag.cmp(&b.tag));
    after.sort_by(|a, b| a.tag.cmp(&b.tag));
    assert_eq!(after.iter().map(|t| (&t.tag, &t.cwd, t.workspace)).collect::<Vec<_>>(), before.iter().map(|t| (&t.tag, &t.cwd, t.workspace)).collect::<Vec<_>>());
    let new = after[0].id;
    conn.send(&ToServer::Watch { ids: vec![new] });
    conn.input(new, b"echo tab=$PULPO_DESKTOP_TAB\r");
    let screen = conn.screen_until(new, Duration::from_secs(10), |s| common::text(s).contains(&format!("tab={}-{new}", server.id())));
    assert!(!common::text(&screen).contains(&after[0].tag));
    close(&mut conn, &after.iter().map(|t| t.id).collect::<Vec<_>>());
    stop(server, conn, &state);
}

fn run(conn: &mut common::Conn, workspace: u64, terminal: Option<u32>, command: &str) -> u32 {
    conn.send(&ToServer::Run { workspace, terminal, command: command.into(), rows: 10, cols: 40 });
    let ToClient::Spawned { id, .. } = conn.until(|m| matches!(m, ToClient::Spawned { workspace: w, .. } if *w == workspace)) else { unreachable!() };
    conn.send(&ToServer::Watch { ids: vec![id] });
    id
}

#[test]
fn run_types_into_an_idle_terminal() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let id = spawn(&mut conn, ws.id);
    conn.screen_until(id, Duration::from_secs(5), prompt);
    assert_eq!(run(&mut conn, ws.id, Some(id), "echo ran-$((40+2))-here"), id);
    let screen = conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).contains("ran-42-here"));
    assert!(common::text(&screen).contains("ran-42-here"), "{}", common::text(&screen));
    close(&mut conn, &[id]);
    stop(server, conn, &state);
}

#[test]
fn run_opens_a_terminal_when_busy() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    let busy = spawn(&mut conn, ws.id);
    conn.screen_until(busy, Duration::from_secs(5), prompt);
    conn.input(busy, b"sleep 30\r");
    conn.screen_until(busy, Duration::from_secs(5), |s| common::text(s).contains("sleep 30"));
    std::thread::sleep(Duration::from_millis(500));
    let id = run(&mut conn, ws.id, Some(busy), "echo ran-$((40+2))-there");
    assert_ne!(id, busy);
    let screen = conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).contains("ran-42-there"));
    assert!(common::text(&screen).contains("ran-42-there"), "{}", common::text(&screen));
    close(&mut conn, &[busy, id]);
    stop(server, conn, &state);
}

#[test]
fn run_never_types_into_another_workspace() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let a = folder(&mut conn, &state);
    let other = state.join("code/other");
    std::fs::create_dir_all(&other).unwrap();
    common::git(&other, &["init", "-q"]);
    conn.send(&ToServer::Create { repo: other, name: String::new(), branch: None, isolated: false, agent: None });
    let b = wait_for(&mut conn, |w| w.id != a.id);
    let theirs = spawn(&mut conn, b.id);
    conn.screen_until(theirs, Duration::from_secs(5), prompt);
    let id = run(&mut conn, a.id, Some(theirs), "echo ran-$((40+2))-mine");
    assert_ne!(id, theirs);
    conn.screen_until(id, Duration::from_secs(5), |s| common::text(s).contains("ran-42-mine"));
    close(&mut conn, &[theirs, id]);
    stop(server, conn, &state);
}

fn comment() -> pulpo_server::changes::Comment {
    pulpo_server::changes::Comment { id: 1, path: "src/main.rs".into(), deleted: false, first: 2, last: 3, text: "Why?".into(), code: vec!["a".into()], outdated: false }
}

fn comments_on_hello(state: &Path) -> Vec<ToClient> {
    let mut conn = common::Conn::open(&common::sock(state));
    conn.until(|m| matches!(m, ToClient::Agents { .. }));
    let mut found = Vec::new();
    loop {
        match conn.until(|m| matches!(m, ToClient::Comments { .. } | ToClient::Chats { .. })) {
            ToClient::Chats { .. } => return found,
            message => found.push(message),
        }
    }
}

#[test]
fn comments_reach_every_app_and_go_with_their_workspace() {
    let state = common::state();
    let server = common::serve(&state);
    let mut a = common::Conn::open(&common::sock(&state));
    let mut b = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut a, &state);
    let told = ToClient::Comments { workspace: ws.id, list: vec![comment()] };
    a.send(&ToServer::Comments { workspace: ws.id, list: vec![comment()] });
    assert_eq!(a.until(|m| matches!(m, ToClient::Comments { .. })), told);
    assert_eq!(b.until(|m| matches!(m, ToClient::Comments { .. })), told);
    assert_eq!(comments_on_hello(&state), vec![told]);
    a.send(&ToServer::Delete { id: ws.id });
    wait_for_none(&mut a);
    assert_eq!(comments_on_hello(&state), vec![]);
    drop(b);
    stop(server, a, &state);
}

#[test]
fn comments_survive_an_upgrade() {
    let state = common::state();
    let server = common::serve(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state);
    conn.send(&ToServer::Comments { workspace: ws.id, list: vec![comment()] });
    conn.until(|m| matches!(m, ToClient::Comments { .. }));
    common::upgrade(&mut conn, &state);
    assert_eq!(comments_on_hello(&state), vec![ToClient::Comments { workspace: ws.id, list: vec![comment()] }]);
    stop(server, conn, &state);
}

/// Member comments on pull request #7, as the fake gh prints them.
fn pull_request(state: &Path, comments: &[&str]) {
    let nodes: Vec<String> = comments
        .iter()
        .map(|id| format!(r#"{{"id":"{id}","url":"u/{id}","body":"Please fix {id}.","author":{{"__typename":"User","login":"ann"}},"authorAssociation":"MEMBER"}}"#))
        .collect();
    let json = format!(
        r#"{{"data":{{"viewer":{{"login":"me"}},"repository":{{"pullRequests":{{"nodes":[{{"number":7,"url":"https://github.com/o/r/pull/7","state":"OPEN","isDraft":false,"reviewDecision":null,
        "commits":{{"nodes":[]}},"reviewThreads":{{"nodes":[]}},"reviews":{{"nodes":[]}},"comments":{{"nodes":[{}]}}}}]}}}}}}}}"#,
        nodes.join(",")
    );
    std::fs::write(state.join("pull.json.new"), json).unwrap();
    std::fs::rename(state.join("pull.json.new"), state.join("pull.json")).unwrap();
}

/// Its gh prints `pull.json`, or fails while `gh-fails` exists, and logs the folder of each call in `gh-calls`.
fn watch_server(state: &Path) -> Child {
    let s = state.display();
    common::tool(&state.join("bin"), "gh", &format!("pwd >> {s}/gh-calls\n[ -e {s}/gh-fails ] && {{ echo 'not logged in' >&2; exit 1; }}\ncat {s}/pull.json"));
    let path = format!("{s}/bin:{}", std::env::var("PATH").unwrap_or_default());
    common::serve_command(state, &path).env("PULPO_DESKTOP_PR_POLL_SECS", "1").spawn().unwrap()
}

fn gh_calls(state: &Path, folder: &str, at_least: usize) -> usize {
    let started = Instant::now();
    loop {
        let calls = std::fs::read_to_string(state.join("gh-calls")).unwrap_or_default().lines().filter(|l| l.ends_with(folder)).count();
        if calls >= at_least {
            return calls;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "gh asked {calls} times");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// As a new app sees them: changes are only sent once.
fn seen(state: &Path, ws: u64, pred: impl Fn(&ChatInfo, Option<&PullInfo>) -> bool) {
    let started = Instant::now();
    loop {
        let mut conn = common::Conn::open(&common::sock(state));
        let ToClient::Chats { list: chats, .. } = conn.until(|m| matches!(m, ToClient::Chats { .. })) else { unreachable!() };
        let ToClient::Pulls { list: pulls } = conn.until(|m| matches!(m, ToClient::Pulls { .. })) else { unreachable!() };
        let pull = pulls.iter().find(|p| p.workspace == ws);
        if chats.iter().any(|c| c.workspace == ws && pred(c, pull)) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "{chats:?} {pull:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn ready(chat: &ChatInfo) -> bool {
    matches!(chat.status, ChatStatus::Quiet | ChatStatus::ToRead)
}

/// The app shows this chat from now on.
fn transcript(conn: &mut common::Conn, ws: u64) -> Vec<Entry> {
    conn.send(&ToServer::Chat { workspace: Some(ws) });
    let ToClient::Transcript { entries, .. } = conn.until(|m| matches!(m, ToClient::Transcript { workspace, .. } if *workspace == ws)) else { unreachable!() };
    entries
}

fn delivered(conn: &mut common::Conn, ws: u64) -> String {
    let ToClient::ChatEntry { entry: Entry::Prompt { text, .. }, .. } = conn.until(|m| matches!(m, ToClient::ChatEntry { workspace, entry: Entry::Prompt { .. } } if *workspace == ws)) else { unreachable!() };
    text
}

fn kill(mut server: Child, state: &Path) {
    server.kill().unwrap();
    server.wait().unwrap();
    let _ = std::fs::remove_dir_all(state);
}

#[test]
fn delivers_new_feedback_once_and_shows_the_pull_request_across_restarts() {
    let state = common::state();
    common::agents_toml(&state, &[]);
    pull_request(&state, &["old"]);
    let mut server = watch_server(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state).id;
    seen(&state, ws, |c, p| ready(c) && p.is_some());
    assert_eq!(transcript(&mut conn, ws), []);
    pull_request(&state, &["old", "new"]);
    let text = delivered(&mut conn, ws);
    assert!(text.starts_with("New feedback on pull request #7") && text.contains("Please fix new.") && !text.contains("Please fix old."), "{text}");
    server.kill().unwrap();
    server.wait().unwrap();
    conn.hung_up();
    std::fs::write(state.join("gh-fails"), "").unwrap();
    let server = watch_server(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    seen(&state, ws, |_, p| p.is_some_and(|p| p.comments == 2));
    std::fs::remove_file(state.join("gh-fails")).unwrap();
    seen(&state, ws, |c, p| ready(c) && p.is_some());
    gh_calls(&state, "/shop", gh_calls(&state, "/shop", 0) + 2);
    let prompts = transcript(&mut conn, ws).into_iter().filter(|e| matches!(e, Entry::Prompt { .. })).count();
    assert_eq!(prompts, 1);
    kill(server, &state);
}

#[test]
fn holds_feedback_until_the_chat_can_take_it() {
    let state = common::state();
    std::fs::create_dir_all(state.join("config/pulpo-desktop")).unwrap();
    std::fs::write(state.join("config/pulpo-desktop/agents.toml"), "[[agent]]\nname = \"Fake\"\ncommand = \"/nonexistent/agent\"\n").unwrap();
    pull_request(&state, &["old"]);
    let server = watch_server(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state).id;
    seen(&state, ws, |c, p| c.status == ChatStatus::Failed && p.is_some());
    pull_request(&state, &["old", "new"]);
    seen(&state, ws, |_, p| p.is_some_and(|p| p.comments == 2));
    assert_eq!(transcript(&mut conn, ws), [], "nothing sent to a failed agent, not even as not sent");
    common::agents_toml(&state, &[]);
    conn.send(&ToServer::RetryChat { workspace: ws });
    let text = delivered(&mut conn, ws);
    assert!(text.contains("Please fix new.") && !text.contains("Please fix old."), "{text}");
    kill(server, &state);
}

#[test]
fn the_toggle_stops_deliveries_but_keeps_the_info() {
    let state = common::state();
    common::agents_toml(&state, &[]);
    pull_request(&state, &["old"]);
    let server = watch_server(&state);
    let _kill = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state).id;
    seen(&state, ws, |c, p| ready(c) && p.is_some_and(|p| p.watching));
    conn.send(&ToServer::WatchPull { workspace: ws, on: false });
    assert_eq!(transcript(&mut conn, ws), []);
    pull_request(&state, &["old", "new"]);
    seen(&state, ws, |_, p| p.is_some_and(|p| p.comments == 2 && !p.watching));
    conn.send(&ToServer::WatchPull { workspace: ws, on: true });
    seen(&state, ws, |_, p| p.is_some_and(|p| p.watching));
    pull_request(&state, &["old", "new", "newer"]);
    let text = delivered(&mut conn, ws);
    assert!(text.contains("Please fix newer.") && !text.contains("Please fix new."), "what came while off stays unsent: {text}");
    kill(server, &state);
}

#[test]
fn a_failing_gh_shows_no_pull_request_and_backs_off() {
    let state = common::state();
    pull_request(&state, &["old"]);
    std::fs::write(state.join("gh-fails"), "").unwrap();
    let server = watch_server(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    let ws = folder(&mut conn, &state).id;
    gh_calls(&state, "/shop", 1);
    let started = Instant::now();
    gh_calls(&state, "/shop", 3);
    assert!(started.elapsed() >= Duration::from_secs(5), "asked again after {:?}", started.elapsed());
    seen(&state, ws, |_, p| p.is_none());
    std::fs::remove_file(state.join("gh-fails")).unwrap();
    let repo = state.join("code/other");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "-q"]);
    conn.send(&ToServer::Create { repo, name: String::new(), branch: None, isolated: false, agent: None });
    let other = wait_for(&mut conn, |w| w.id != ws).id;
    seen(&state, other, |_, p| p.is_some());
    std::fs::write(state.join("gh-fails"), "").unwrap();
    gh_calls(&state, "/other", gh_calls(&state, "/other", 0) + 2);
    seen(&state, other, |_, p| p.is_some_and(|p| p.number == 7));
    conn.send(&ToServer::Rename { id: ws, label: "Still here".into() });
    wait_for(&mut conn, |w| w.label == "Still here");
    stop(server, conn, &state);
}
