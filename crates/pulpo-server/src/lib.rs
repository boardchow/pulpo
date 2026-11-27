pub use agent_client_protocol::v1::schema as acp;

pub mod agents;
pub mod chat;
pub mod changes;
pub mod chats;
pub mod client;
pub mod git;
pub mod paths;
pub mod procs;
pub mod pty;
pub mod pulls;
pub mod proto;
pub mod projects;
pub mod repos;
pub mod screen;
pub mod scripts;
pub mod server;
pub mod stopping;
pub mod terminal;
pub mod transcript;
pub mod workspaces;
pub mod worktree;

#[cfg(test)]
pub(crate) fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pa-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
