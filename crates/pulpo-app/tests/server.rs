mod common;

use std::time::{Duration, Instant};

use pulpo_server::proto::ToClient;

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
