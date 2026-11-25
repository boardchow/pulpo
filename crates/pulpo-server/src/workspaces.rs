use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::paths;
use crate::worktree::{self, Config, Worktree};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Isolated,
    Folder,
}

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
    pub label: String,
    pub repo: PathBuf,
    pub root: PathBuf,
    pub kind: Kind,
    pub phase: Phase,
    pub worktree: Option<Worktree>,
}

fn registry_path() -> PathBuf {
    paths::state_dir().join("workspaces.json")
}

pub fn all() -> Vec<Workspace> {
    fs::read(registry_path()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save(list: &[Workspace]) -> Result<()> {
    let tmp = registry_path().with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_vec_pretty(list)?)?;
    fs::rename(&tmp, registry_path())?;
    Ok(())
}

fn locked<T>(run: impl FnOnce() -> Result<T>) -> Result<T> {
    let dir = paths::state_dir();
    fs::create_dir_all(&dir)?;
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("workspaces.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    run()
}

fn update<T>(change: impl FnOnce(&mut Vec<Workspace>) -> Result<T>) -> Result<T> {
    locked(|| {
        let mut list = all();
        let result = change(&mut list)?;
        save(&list)?;
        Ok(result)
    })
}

fn next_id(list: &[Workspace]) -> u64 {
    list.iter().map(|w| w.id).max().unwrap_or(0) + 1
}

fn taken_ports(list: &[Workspace]) -> BTreeSet<u16> {
    let mut taken = BTreeSet::new();
    for wt in list.iter().filter(|w| w.kind == Kind::Isolated).filter_map(|w| w.worktree.as_ref()) {
        taken.extend(wt.port.into_iter().flat_map(|p| p..p + worktree::BLOCK));
        taken.extend(wt.ports.iter().map(|(_, p)| *p));
    }
    taken
}

pub fn add_folder(repo: &Path) -> Result<Workspace> {
    update(|list| {
        let label = repo.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let ws = Workspace { id: next_id(list), label, repo: repo.to_path_buf(), root: repo.to_path_buf(), kind: Kind::Folder, phase: Phase::Ready, worktree: None };
        list.push(ws.clone());
        Ok(ws)
    })
}

pub fn add_isolated(repo: &Path, label: &str, branch: Option<&str>, config: &Config) -> Result<(Workspace, Vec<String>)> {
    let name = worktree::slug(label);
    if name.is_empty() {
        bail!("Name the workspace with at least one letter or digit.");
    }
    locked(|| {
        let mut list = all();
        let (wt, notes) = worktree::create(repo, &name, branch, config, &taken_ports(&list))?;
        let ws = Workspace { id: next_id(&list), label: label.to_string(), repo: repo.to_path_buf(), root: wt.root.clone(), kind: Kind::Isolated, phase: Phase::Ready, worktree: Some(wt) };
        list.push(ws.clone());
        if let Err(e) = save(&list) {
            worktree::undo(ws.worktree.as_ref().expect("isolated"));
            return Err(e);
        }
        Ok((ws, notes))
    })
}

fn with<T>(id: u64, change: impl FnOnce(&mut Workspace) -> T) -> Result<T> {
    update(|list| match list.iter_mut().find(|w| w.id == id) {
        Some(ws) => Ok(change(ws)),
        None => bail!("no workspace {id}"),
    })
}

pub fn set_phase(id: u64, phase: Phase) -> Result<()> {
    with(id, |ws| ws.phase = phase)
}

pub fn rename(id: u64, label: &str) -> Result<()> {
    with(id, |ws| ws.label = label.to_string())
}

pub fn forget(id: u64) -> Result<()> {
    update(|list| {
        list.retain(|w| w.id != id);
        Ok(())
    })
}

pub fn forget_root(root: &Path) -> Result<()> {
    update(|list| {
        list.retain(|w| w.kind != Kind::Isolated || !worktree::same_path(&w.root, root));
        Ok(())
    })
}

fn succeeded(log: &Path) -> bool {
    let text = fs::read_to_string(log).unwrap_or_default();
    let line = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let mut line = line.trim_start();
    // The script colors its verdict.
    while let Some(rest) = line.strip_prefix("\u{1b}[") {
        line = rest.split_once('m').map_or("", |(_, rest)| rest);
    }
    line.starts_with('✓')
}

pub fn settle(alive: impl Fn(i32) -> bool) -> Result<()> {
    update(|list| {
        list.retain_mut(|ws| {
            match ws.phase.clone() {
                Phase::SettingUp { pid, log } if !alive(pid) => {
                    ws.phase = if succeeded(&log) { Phase::Ready } else { Phase::SetupFailed { log } };
                }
                Phase::Removing { pid, log } if !alive(pid) => {
                    if !ws.root.exists() {
                        return false;
                    }
                    ws.phase = Phase::RemoveFailed { log };
                }
                _ => {}
            }
            true
        });
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::tests::{Scratch, run_git};

    fn repo(t: &Path, name: &str) -> PathBuf {
        let repo = t.join(name);
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
        repo
    }

    fn phase_of(id: u64) -> Phase {
        all().into_iter().find(|w| w.id == id).unwrap().phase
    }

    #[test]
    fn folder_workspaces_share_the_repo_and_hold_no_ports() {
        let s = Scratch::new("folders");
        let repo = repo(&s, "shop");
        let a = add_folder(&repo).unwrap();
        let b = add_folder(&repo).unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!((a.id, a.label.as_str(), a.phase.clone()), (1, "shop", Phase::Ready));
        assert_eq!((a.root.clone(), a.kind.clone(), a.worktree.clone()), (repo.clone(), Kind::Folder, None));
        assert_eq!(all().len(), 2);
    }

    #[test]
    fn rename_changes_only_the_label() {
        let s = Scratch::new("rename");
        let repo = repo(&s, "shop");
        let (ws, _) = add_isolated(&repo, "one", None, &Config::default()).unwrap();
        rename(ws.id, "Login bug").unwrap();
        let after = all().into_iter().find(|w| w.id == ws.id).unwrap();
        assert_eq!(after.label, "Login bug");
        assert_eq!((after.root, after.worktree), (ws.root, ws.worktree));
        assert!(rename(99, "x").is_err());
    }

    #[test]
    fn refuses_a_name_already_in_use() {
        let s = Scratch::new("in-use");
        let repo = repo(&s, "shop");
        let config = Config::default();
        let (first, _) = add_isolated(&repo, "Fix Login", None, &config).unwrap();
        assert_eq!(first.label, "Fix Login");
        assert!(first.root.ends_with("shop/fix-login"));
        assert!(add_isolated(&repo, "fix-login", None, &config).is_err());
        assert!(first.root.is_dir());
        assert_eq!(all().len(), 1);
    }

    #[test]
    fn refuses_a_name_without_letters_or_digits() {
        let s = Scratch::new("empty-slug");
        let repo = repo(&s, "shop");
        let e = add_isolated(&repo, " -- ", None, &Config::default()).unwrap_err();
        assert_eq!(e.to_string(), "Name the workspace with at least one letter or digit.");
        assert!(all().is_empty());
    }

    #[test]
    fn isolated_workspaces_never_share_ports() {
        let s = Scratch::new("ports");
        let repo = repo(&s, "shop");
        let config = Config { ports: vec!["APP_PORT".into()], ..Config::default() };
        let (a, _) = add_isolated(&repo, "one", None, &config).unwrap();
        let (b, _) = add_isolated(&repo, "two", None, &config).unwrap();
        let (a, b) = (a.worktree.unwrap(), b.worktree.unwrap());
        assert_ne!(a.port, b.port);
        let used = |w: &crate::worktree::Worktree| {
            let p = w.port.unwrap();
            (p..p + 10).chain(w.ports.iter().map(|(_, p)| *p)).collect::<std::collections::BTreeSet<_>>()
        };
        assert!(used(&a).is_disjoint(&used(&b)));
    }

    #[test]
    fn undoes_the_worktree_when_the_registry_cannot_be_written() {
        let s = Scratch::new("undo");
        let repo = repo(&s, "shop");
        fs::create_dir_all(paths::state_dir().join("workspaces.json.tmp")).unwrap();
        assert!(add_isolated(&repo, "one", None, &Config::default()).is_err());
        assert!(!paths::workspaces_dir().join("shop/one").exists());
        assert!(!run_git(&repo, &["branch", "--list"]).contains("one"));
        assert!(!run_git(&repo, &["worktree", "list"]).contains("workspaces"));
    }

    #[test]
    fn forgets_by_id_or_by_root() {
        let s = Scratch::new("forget");
        let repo = repo(&s, "shop");
        let (a, _) = add_isolated(&repo, "one", None, &Config::default()).unwrap();
        let (b, _) = add_isolated(&repo, "two", None, &Config::default()).unwrap();
        let folder = add_folder(&repo).unwrap();
        forget_root(&repo).unwrap();
        assert_eq!(all().len(), 3);
        forget_root(&a.root).unwrap();
        forget(folder.id).unwrap();
        assert_eq!(all().iter().map(|w| w.id).collect::<Vec<_>>(), [b.id]);
        let (c, _) = add_isolated(&repo, "three", None, &Config::default()).unwrap();
        assert_eq!(c.id, b.id + 1);
    }

    #[test]
    fn a_setup_whose_server_died_is_decided_by_its_log() {
        let s = Scratch::new("settle");
        let repo = repo(&s, "shop");
        let ok_log = s.join("ok.log");
        fs::write(&ok_log, "step\n\u{1b}[1;32m✓ shop-one is ready\u{1b}[0m\n\n").unwrap();
        let bad_log = s.join("bad.log");
        fs::write(&bad_log, "step\nboom\n").unwrap();
        let (a, b, c) = (add_folder(&repo).unwrap().id, add_folder(&repo).unwrap().id, add_folder(&repo).unwrap().id);
        set_phase(a, Phase::SettingUp { pid: 999_999, log: ok_log.clone() }).unwrap();
        set_phase(b, Phase::SettingUp { pid: 999_999, log: bad_log.clone() }).unwrap();
        set_phase(c, Phase::SettingUp { pid: 1, log: bad_log.clone() }).unwrap();
        settle(|pid| pid == 1).unwrap();
        assert_eq!(phase_of(a), Phase::Ready);
        assert_eq!(phase_of(b), Phase::SetupFailed { log: bad_log.clone() });
        assert_eq!(phase_of(c), Phase::SettingUp { pid: 1, log: bad_log });
    }

    #[test]
    fn a_removal_whose_server_died_is_decided_by_the_folder() {
        let s = Scratch::new("settle-removing");
        let repo = repo(&s, "shop");
        let (a, _) = add_isolated(&repo, "one", None, &Config::default()).unwrap();
        let (b, _) = add_isolated(&repo, "two", None, &Config::default()).unwrap();
        let log = s.join("remove.log");
        fs::remove_dir_all(&b.root).unwrap();
        set_phase(a.id, Phase::Removing { pid: 999_999, log: log.clone() }).unwrap();
        set_phase(b.id, Phase::Removing { pid: 999_999, log: log.clone() }).unwrap();
        settle(|_| false).unwrap();
        assert_eq!(phase_of(a.id), Phase::RemoveFailed { log });
        assert_eq!(all().len(), 1);
    }
}
