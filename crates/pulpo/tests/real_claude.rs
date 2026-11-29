mod common;

use std::time::{Duration, Instant};

use pulpo_server::proto::{ChatInfo, ChatStatus, ToClient, ToServer};
use pulpo_server::transcript::{Entry, Item, Transcript};

fn serve(state: &std::path::Path) -> std::process::Child {
    let mut cmd = common::serve_command(state, &std::env::var("PATH").unwrap());
    cmd.env("HOME", std::env::var("HOME").unwrap()).env("PULPO_SERVER_IDLE_SECS", "120");
    let toml = state.join("config/pulpo/agents.toml");
    if std::fs::read_to_string(&toml).is_ok_and(|t| t.contains("/nonexistent")) {
        std::fs::remove_file(&toml).unwrap();
    }
    cmd.spawn().unwrap()
}

fn chat(conn: &mut common::Conn, ws: u64, pred: impl Fn(&ChatInfo) -> bool) -> ChatInfo {
    let found = |list: &[ChatInfo]| list.iter().find(|c| c.workspace == ws && pred(c)).cloned();
    let ToClient::Chats { list, .. } = conn.until(|m| matches!(m, ToClient::Chats { list, .. } if found(list).is_some())) else { unreachable!() };
    found(&list).unwrap()
}

fn turn(conn: &mut common::Conn, ws: u64, allow: bool) -> Vec<Entry> {
    let mut entries = vec![];
    let started = Instant::now();
    loop {
        assert!(started.elapsed() < Duration::from_secs(180), "no end of turn: {entries:#?}");
        if let common::Got::Message(ToClient::ChatEntry { workspace, entry }) = conn.next() {
            if workspace != ws {
                continue;
            }
            if let Entry::Permission { request, options, tool_call } = &entry {
                println!("PERMISSION {:?} options {:?}", tool_call.fields.title, options.iter().map(|o| (o.option_id.to_string(), format!("{:?}", o.kind))).collect::<Vec<_>>());
                let option = options.iter().find(|o| format!("{:?}", o.kind) == "AllowOnce").map(|o| o.option_id.to_string());
                conn.send(&ToServer::Answer { workspace: ws, request: *request, option: option.filter(|_| allow) });
            }
            let ended = matches!(entry, Entry::Ended { .. });
            entries.push(entry);
            if ended {
                return entries;
            }
        }
    }
}

fn show(entries: &[Entry]) {
    for item in Transcript::from_entries(entries).items {
        match item {
            Item::User { text, .. } => println!("USER: {text}"),
            Item::Agent { markdown } => println!("AGENT: {markdown}"),
            Item::Thought { text } => println!("THOUGHT: {}", text.chars().take(80).collect::<String>()),
            Item::Tool { title, kind, status, content, .. } => println!("TOOL: {title} {kind:?} {status:?} ({} contents)", content.len()),
            Item::Plan { entries } => println!("PLAN: {} entries", entries.len()),
            Item::Permission { title, answer, .. } => println!("PERMISSION ITEM: {title} answer={answer:?}"),
            Item::Ended { stop_reason, error } => println!("ENDED: {stop_reason:?} {error:?}"),
            Item::Session { agent } => println!("SESSION: {agent}"),
        }
    }
}

#[test]
#[ignore]
fn real_claude() {
    let state = common::state();
    let repo = state.join("code/demo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("README.md"), "demo\n").unwrap();
    common::git(&repo, &["init", "-q"]);
    let mut server = serve(&state);
    let _first = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    conn.send(&ToServer::Create { repo: repo.clone(), name: String::new(), branch: None, isolated: false, agent: None });
    let ToClient::Workspaces { list } = conn.until(|m| matches!(m, ToClient::Workspaces { list } if !list.is_empty())) else { unreachable!() };
    let ws = list[0].id;
    let first = chat(&mut conn, ws, |c| matches!(c.status, ChatStatus::Quiet | ChatStatus::Failed));
    println!("CHAT {:?} session={:?} error={:?} commands={} modes={:?} options={}", first.status, first.session, first.error, first.commands.len(), first.modes.as_ref().map(|m| m.available_modes.iter().map(|x| x.id.to_string()).collect::<Vec<_>>()), first.options.len());
    assert_eq!(first.status, ChatStatus::Quiet, "{:?}", first.error);
    conn.send(&ToServer::Chat { workspace: Some(ws) });
    conn.until(|m| matches!(m, ToClient::Transcript { .. }));
    conn.send(&ToServer::Prompt { workspace: ws, text: "Reply with exactly the word pong and nothing else.".into(), images: vec![], files: vec![] });
    show(&turn(&mut conn, ws, true));
    let later = chat(&mut conn, ws, |_| true);
    println!("COMMANDS AFTER A TURN: {} e.g. {:?}", later.commands.len(), later.commands.iter().take(5).map(|c| c.name.clone()).collect::<Vec<_>>());
    conn.send(&ToServer::Prompt { workspace: ws, text: "Run the shell command `echo pulpo-ok` with your Bash tool and tell me its output in one line.".into(), images: vec![], files: vec![] });
    show(&turn(&mut conn, ws, true));
    let text = "Start `sleep 10` with your Bash tool in the background (run_in_background) and end your turn at once, without waiting for it.";
    conn.send(&ToServer::Prompt { workspace: ws, text: text.into(), images: vec![], files: vec![] });
    show(&turn(&mut conn, ws, true));
    println!("IN BACKGROUND: {:?}", chat(&mut conn, ws, |c| !c.tasks.is_empty()).tasks);
    chat(&mut conn, ws, |c| c.tasks.is_empty());
    let text = "Start `sleep 3` with your Bash tool in the background and end your turn at once. When it has finished, start a subagent in the background with your Agent tool, with the description `Nap reviewer`, that runs `sleep 10` and replies done, and end that turn at once too.";
    conn.send(&ToServer::Prompt { workspace: ws, text: text.into(), images: vec![], files: vec![] });
    show(&turn(&mut conn, ws, true));
    let napping = |c: &ChatInfo| c.tasks.iter().any(|t| t == "Nap reviewer");
    println!("IN BACKGROUND: {:?}", chat(&mut conn, ws, napping).tasks);
    chat(&mut conn, ws, |c| !napping(c));
    conn.send(&ToServer::Chat { workspace: Some(ws) });
    let ToClient::Transcript { entries, .. } = conn.until(|m| matches!(m, ToClient::Transcript { .. })) else { unreachable!() };
    show(&entries[entries.iter().rposition(|e| matches!(e, Entry::Prompt { .. })).unwrap()..]);
    let _ = server.kill();
    let _ = server.wait();
    drop(_first);
    conn.hung_up();
    server = serve(&state);
    let _second = common::KillOnPanic(server.id());
    let mut conn = common::Conn::open(&common::sock(&state));
    let again = chat(&mut conn, ws, |c| matches!(c.status, ChatStatus::Quiet | ChatStatus::ToRead | ChatStatus::Failed));
    println!("AFTER RESTART {:?} session={:?} same={} read_only={} error={:?}", again.status, again.session, again.session == first.session, again.read_only, again.error);
    conn.send(&ToServer::Chat { workspace: Some(ws) });
    let ToClient::Transcript { entries, .. } = conn.until(|m| matches!(m, ToClient::Transcript { .. })) else { unreachable!() };
    println!("TRANSCRIPT KEPT: {} entries", entries.len());
    if !again.read_only {
        conn.send(&ToServer::Prompt { workspace: ws, text: "What single word did you reply with to my first message?".into(), images: vec![], files: vec![] });
        show(&turn(&mut conn, ws, true));
    }
    conn.send(&ToServer::Delete { id: ws });
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        if let common::Got::Message(ToClient::Workspaces { list }) = conn.next() {
            if list.is_empty() {
                break;
            }
        }
    }
    let _ = server.kill();
    let _ = server.wait();
    let _ = std::fs::remove_dir_all(&state);
}
