use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;

use crate::{paths, worktree};

const DEFAULTS: &str = r#"[[agent]]
name = "Claude"
# Runs the adapter itself: under plain npx, npm stays as its parent and holds about 44 MB.
command = "sh"
args = ["-c", "exec \"$(npx -y -p @agentclientprotocol/claude-agent-acp -c 'command -v claude-agent-acp')\""]
resume = ["claude", "--resume", "{session}"]

# [[agent]]
# name = "Codex"
# command = "npx"
# args = ["-y", "@agentclientprotocol/codex-acp"]

# [[agent]]
# name = "Gemini"
# command = "npx"
# args = ["-y", "@google/gemini-cli", "--experimental-acp"]
"#;

#[derive(Deserialize, Debug, Clone, PartialEq)]
pub struct Agent {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub resume: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct File {
    #[serde(default)]
    agent: Vec<Agent>,
}

impl Agent {
    pub fn resume_command(&self, session: &str) -> Option<String> {
        let words = self.resume.as_ref()?;
        Some(words.iter().map(|w| quote_if_needed(&w.replace("{session}", session))).collect::<Vec<_>>().join(" "))
    }
}

fn quote_if_needed(word: &str) -> String {
    let plain = !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c));
    if plain { word.to_string() } else { worktree::quote(word) }
}

fn file() -> PathBuf {
    paths::config_dir().join("agents.toml")
}

pub fn load() -> Result<Vec<Agent>> {
    let path = file();
    if !path.exists() {
        fs::create_dir_all(paths::config_dir())?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, DEFAULTS)?;
        fs::rename(&tmp, &path)?;
    }
    let text = fs::read_to_string(&path).with_context(|| format!("{} can't be read", path.display()))?;
    let file: File = toml::from_str(&text).with_context(|| format!("{} can't be read: fix or remove it", path.display()))?;
    Ok(file.agent)
}

pub fn find(name: &str) -> Result<Agent> {
    load()?.into_iter().find(|a| a.name == name).ok_or_else(|| anyhow!("no agent named {name} in {}", file().display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(name: &str) {
        paths::use_test_root(&crate::scratch(name));
    }

    #[test]
    fn writes_the_defaults_on_first_load() {
        root("agents-defaults");
        let first = load().unwrap();
        assert_eq!(first.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Claude"]);
        assert_eq!(first[0].command, "sh");
        assert!(matches!(&first[0].args[..], [c, script] if c == "-c" && script.starts_with("exec ") && script.contains("@agentclientprotocol/claude-agent-acp")), "{:?}", first[0].args);
        let text = fs::read_to_string(file()).unwrap();
        assert!(text.contains("# name = \"Codex\"") && text.contains("# name = \"Gemini\""));
        assert_eq!(load().unwrap(), first);
    }

    #[test]
    fn reads_an_edited_file() {
        root("agents-edited");
        fs::create_dir_all(paths::config_dir()).unwrap();
        fs::write(file(), "[[agent]]\nname = \"Local\"\ncommand = \"my-agent\"\nenv = { A = \"1\" }\n").unwrap();
        let agent = Agent { name: "Local".into(), command: "my-agent".into(), args: vec![], env: [("A".to_string(), "1".to_string())].into(), resume: None };
        assert_eq!(load().unwrap(), [agent]);
    }

    #[test]
    fn refuses_a_broken_file() {
        root("agents-broken");
        fs::create_dir_all(paths::config_dir()).unwrap();
        fs::write(file(), "[[agent\n").unwrap();
        let err = format!("{:#}", load().unwrap_err());
        assert!(err.contains("agents.toml"));
        assert_eq!(fs::read_to_string(file()).unwrap(), "[[agent\n");
    }

    #[test]
    fn fills_the_session_into_the_resume_command() {
        root("agents-resume");
        let claude = find("Claude").unwrap();
        assert_eq!(claude.resume_command("abc").as_deref(), Some("claude --resume abc"));
        assert_eq!(claude.resume_command("a b").as_deref(), Some("claude --resume 'a b'"));
        let none = Agent { resume: None, ..claude };
        assert_eq!(none.resume_command("abc"), None);
    }
}
