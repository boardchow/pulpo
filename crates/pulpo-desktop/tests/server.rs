mod common;

use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use pulpo_server::proto::{ToClient, ToServer};
use pulpo_server::workspaces::{Kind, Phase, Workspace};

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
    conn.send(&ToServer::Create { repo: repo.to_path_buf(), name: name.into(), branch: None, isolated: true });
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
    conn.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false });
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
    a.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false });
    let ws = wait_for(&mut b, |w| w.kind == Kind::Folder);
    a.send(&ToServer::Rename { id: ws.id, label: "Questions".into() });
    wait_for(&mut b, |w| w.label == "Questions");
    drop(b);
    stop(server, a, &state);
}

#[test]
fn resets_the_database_of_a_workspace_that_has_one() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo seeded\"\ndb = \"postgres\"\ndb_service = \"db\"\nfresh = \"echo fresh database made\"\n");
    common::tool(&state.join("bin"), "docker", "exit 0");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| w.phase == Phase::Ready);
    conn.send(&ToServer::ResetDatabase { id: ws.id });
    let resetting = wait_for(&mut conn, |w| matches!(&w.phase, Phase::SettingUp { log, .. } if log.file_name().unwrap().to_string_lossy().starts_with("reset-")));
    let Phase::SettingUp { log, .. } = resetting.phase else { unreachable!() };
    wait_for(&mut conn, |w| w.phase == Phase::Ready);
    let text = std::fs::read_to_string(log).unwrap();
    assert!(text.contains("fresh database made") && text.contains("✓ database reset"), "{text}");
    stop(server, conn, &state);
}

#[test]
fn refuses_to_reset_a_workspace_without_a_database() {
    let state = common::state();
    let repo = common::repo_with_origin(&state.join("code"));
    settings(&state, "setup = \"echo seeded\"\n");
    let server = common::serve(&state);
    let mut conn = common::Conn::open(&common::sock(&state));
    create(&mut conn, &repo, "one");
    let ws = wait_for(&mut conn, |w| w.phase == Phase::Ready);
    conn.send(&ToServer::ResetDatabase { id: ws.id });
    assert_eq!(conn.until(|m| matches!(m, ToClient::Error { .. })), ToClient::Error { message: "This workspace has no database to reset.".into() });
    stop(server, conn, &state);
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
    conn.send(&ToServer::ResetDatabase { id: ws.id });
    let ToClient::Error { message } = conn.until(|m| matches!(m, ToClient::Error { .. })) else { unreachable!() };
    assert!(message.contains("busy"), "{message}");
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
    let ToClient::Hello { pid, exe, .. } = conn.until(|m| matches!(m, ToClient::Hello { .. })) else { unreachable!() };
    create(&mut conn, &repo, "one");
    wait_for(&mut conn, |w| matches!(w.phase, Phase::SettingUp { .. }));
    conn.send(&ToServer::Upgrade { exe });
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
    conn.send(&ToServer::Upgrade { exe: state.join("missing") });
    let ToClient::Error { message } = conn.until(|m| matches!(m, ToClient::Error { .. })) else { unreachable!() };
    assert!(message.contains("could not upgrade"), "{message}");
    assert!(server.try_wait().unwrap().is_none());
    assert!(!state.join("state/pulpo-desktop/server/upgrade.json").exists());
    conn.send(&ToServer::Hello { protocol: 1 });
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
    conn.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false });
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
