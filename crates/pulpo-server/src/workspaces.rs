use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::{chats, paths};
use crate::worktree::{self, Config, Worktree};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Isolated,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    /// Its server's pid: a creation outlives no server.
    Creating { pid: i32 },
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

pub fn load() -> Result<Vec<Workspace>> {
    let path = registry_path();
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("{} can't be read: fix or remove it", path.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(anyhow::Error::from(e).context(format!("{} can't be read", path.display()))),
    }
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
        let mut list = load()?;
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

/// Listed at once; git makes it outside the registry's lock, as a hook can hang.
pub fn add_isolated(repo: &Path, label: &str, branch: Option<&str>, config: &Config, reserved: impl FnOnce(u64)) -> Result<(Workspace, Vec<String>)> {
    let name = worktree::slug(label);
    if name.is_empty() {
        bail!("Name the workspace with at least one letter or digit.");
    }
    let ws = update(|list| {
        let wt = worktree::reserve(repo, &name, config, &taken_ports(list))?;
        if list.iter().any(|w| w.kind == Kind::Isolated && worktree::same_path(&w.root, &wt.root)) {
            bail!("{} already exists", wt.root.display());
        }
        let phase = Phase::Creating { pid: std::process::id() as i32 };
        let ws = Workspace { id: next_id(list), label: label.to_string(), repo: repo.to_path_buf(), root: wt.root.clone(), kind: Kind::Isolated, phase, worktree: Some(wt) };
        list.push(ws.clone());
        Ok(ws)
    })?;
    reserved(ws.id);
    let made = worktree::create(ws.worktree.clone().expect("isolated"), branch, config).and_then(|(wt, notes)| {
        let committed = with(ws.id, |w| {
            w.worktree = Some(wt.clone());
            w.clone()
        });
        if committed.is_err() {
            worktree::undo(&wt);
        }
        committed.map(|ws| (ws, notes))
    });
    if made.is_err() {
        let _ = forget(ws.id);
    }
    made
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
    })?;
    chats::forget(id);
    Ok(())
}

pub fn forget_root(root: &Path) -> Result<()> {
    let gone: Vec<u64> = update(|list| Ok(list.extract_if(.., |w| w.kind == Kind::Isolated && worktree::same_path(&w.root, root)).map(|w| w.id).collect()))?;
    gone.into_iter().for_each(chats::forget);
    Ok(())
}

pub fn without_escapes(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
        } else if chars.next_if_eq(&'[').is_some() {
            while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
        }
    }
    out
}

/// The script ends with port lines and a cursor escape: the verdict is the last line that is one.
fn succeeded(log: &Path) -> bool {
    let text = fs::read_to_string(log).unwrap_or_default();
    let verdict = text.lines().rev().map(without_escapes).find(|l| l.trim_start().starts_with(['✓', '✗']));
    verdict.is_some_and(|l| l.trim_start().starts_with('✓'))
}

/// `alive` gets the log of a script, none for a creation.
pub fn settle(alive: impl Fn(i32, Option<&Path>) -> bool) -> Result<()> {
    update(|list| {
        list.retain_mut(|ws| {
            match ws.phase.clone() {
                Phase::Creating { pid } if !alive(pid, None) => {
                    let Some(wt) = ws.worktree.as_ref().filter(|_| ws.root.exists()) else { return false };
                    let log = crate::scripts::log_path("setup", &wt.project);
                    let _ = fs::create_dir_all(log.parent().expect("in the logs folder"));
                    let _ = fs::write(&log, "✗ The server stopped while it created this workspace: delete it and create it again.\n");
                    ws.phase = Phase::SetupFailed { log };
                }
                Phase::SettingUp { pid, log } if !alive(pid, Some(&log)) => {
                    ws.phase = if succeeded(&log) { Phase::Ready } else { Phase::SetupFailed { log } };
                }
                Phase::Removing { pid, log } if !alive(pid, Some(&log)) => {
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
        let (ws, _) = add_isolated(&repo, "one", None, &Config::default(), |_| {}).unwrap();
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
        let (first, _) = add_isolated(&repo, "Fix Login", None, &config, |_| {}).unwrap();
        assert_eq!(first.label, "Fix Login");
        assert!(first.root.ends_with("shop/fix-login"));
        assert!(add_isolated(&repo, "fix-login", None, &config, |_| {}).is_err());
        assert!(first.root.is_dir());
        assert_eq!(all().len(), 1);
    }

    #[test]
    fn refuses_a_name_without_letters_or_digits() {
        let s = Scratch::new("empty-slug");
        let repo = repo(&s, "shop");
        let e = add_isolated(&repo, " -- ", None, &Config::default(), |_| {}).unwrap_err();
        assert_eq!(e.to_string(), "Name the workspace with at least one letter or digit.");
        assert!(all().is_empty());
    }

    #[test]
    fn isolated_workspaces_never_share_ports() {
        let s = Scratch::new("ports");
        let repo = repo(&s, "shop");
        let config = Config { ports: vec!["APP_PORT".into()], ..Config::default() };
        let (a, _) = add_isolated(&repo, "one", None, &config, |_| {}).unwrap();
        let (b, _) = add_isolated(&repo, "two", None, &config, |_| {}).unwrap();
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
        assert!(add_isolated(&repo, "one", None, &Config::default(), |_| {}).is_err());
        assert!(!paths::workspaces_dir().join("shop/one").exists());
        assert!(!run_git(&repo, &["branch", "--list"]).contains("one"));
        assert!(!run_git(&repo, &["worktree", "list"]).contains("workspaces"));
    }

    #[test]
    fn forgets_by_id_or_by_root() {
        let s = Scratch::new("forget");
        let repo = repo(&s, "shop");
        let (a, _) = add_isolated(&repo, "one", None, &Config::default(), |_| {}).unwrap();
        let (b, _) = add_isolated(&repo, "two", None, &Config::default(), |_| {}).unwrap();
        let folder = add_folder(&repo).unwrap();
        chats::save_notes(folder.id, &[chats::Note { id: 1, text: "ship".into(), images: Default::default(), in_prompt: false }]).unwrap();
        forget_root(&repo).unwrap();
        assert_eq!(all().len(), 3);
        forget_root(&a.root).unwrap();
        forget(folder.id).unwrap();
        assert_eq!(chats::notes(folder.id).unwrap(), []);
        assert_eq!(all().iter().map(|w| w.id).collect::<Vec<_>>(), [b.id]);
        let (c, _) = add_isolated(&repo, "three", None, &Config::default(), |_| {}).unwrap();
        assert_eq!(c.id, b.id + 1);
    }

    #[test]
    fn a_failed_save_keeps_the_chat() {
        let s = Scratch::new("forget-fails");
        let repo = repo(&s, "shop");
        let (isolated, _) = add_isolated(&repo, "one", None, &Config::default(), |_| {}).unwrap();
        let folder = add_folder(&repo).unwrap();
        let chats: Vec<PathBuf> = [isolated.id, folder.id].iter().map(|id| paths::state_dir().join(format!("chats/{id}"))).collect();
        chats.iter().for_each(|c| fs::create_dir_all(c).unwrap());
        fs::create_dir_all(paths::state_dir().join("workspaces.json.tmp")).unwrap();
        assert!(forget_root(&isolated.root).is_err() && forget(folder.id).is_err());
        assert!(chats.iter().all(|c| c.exists()));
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
        settle(|pid, _| pid == 1).unwrap();
        assert_eq!(phase_of(a), Phase::Ready);
        assert_eq!(phase_of(b), Phase::SetupFailed { log: bad_log.clone() });
        assert_eq!(phase_of(c), Phase::SettingUp { pid: 1, log: bad_log });
    }

    #[test]
    fn a_removal_whose_server_died_is_decided_by_the_folder() {
        let s = Scratch::new("settle-removing");
        let repo = repo(&s, "shop");
        let (a, _) = add_isolated(&repo, "one", None, &Config::default(), |_| {}).unwrap();
        let (b, _) = add_isolated(&repo, "two", None, &Config::default(), |_| {}).unwrap();
        let log = s.join("remove.log");
        fs::remove_dir_all(&b.root).unwrap();
        set_phase(a.id, Phase::Removing { pid: 999_999, log: log.clone() }).unwrap();
        set_phase(b.id, Phase::Removing { pid: 999_999, log: log.clone() }).unwrap();
        settle(|_, _| false).unwrap();
        assert_eq!(phase_of(a.id), Phase::RemoveFailed { log });
        assert_eq!(all().len(), 1);
    }

    #[test]
    fn a_log_written_by_the_real_script_is_decided_by_its_verdict() {
        let s = Scratch::new("settle-real");
        let repo = repo(&s, "shop");
        fs::write(repo.join("schema.rb"), "kept\n").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-q", "-m", "b"]);
        let wt = crate::worktree::Worktree { name: "one".into(), repo: repo.clone(), root: repo.clone(), ports: vec![("APP_PORT".into(), 30011)], port: Some(30000), ..Default::default() };
        let log_of = |config: &Config, name: &str| {
            let script = crate::worktree::setup_script(&wt, config, &[]);
            let out = std::process::Command::new("sh").args(["-c", &script]).output().unwrap();
            let log = s.join(name);
            fs::write(&log, out.stdout).unwrap();
            log
        };
        let ok = log_of(&Config { setup: "echo dump > schema.rb".into(), ..Config::default() }, "ok.log");
        assert_eq!(fs::read_to_string(repo.join("schema.rb")).unwrap(), "kept\n");
        let bad = log_of(&Config { setup: "false".into(), ..Config::default() }, "bad.log");
        let text = fs::read_to_string(&ok).unwrap();
        assert!(text.contains("Putting back the files the setup changed\u{1b}[0m\n  schema.rb\n"), "{text:?}");
        assert!(text.contains("APP_PORT: localhost:30011") && text.ends_with("\u{1b}[?25l"), "{text:?}");
        let (a, b) = (add_folder(&repo).unwrap().id, add_folder(&repo).unwrap().id);
        set_phase(a, Phase::SettingUp { pid: 999_999, log: ok }).unwrap();
        set_phase(b, Phase::SettingUp { pid: 999_999, log: bad.clone() }).unwrap();
        settle(|_, _| false).unwrap();
        assert_eq!(phase_of(a), Phase::Ready);
        assert_eq!(phase_of(b), Phase::SetupFailed { log: bad });
    }

    #[test]
    fn a_new_workspace_is_listed_and_the_registry_free_while_git_makes_it() {
        let s = Scratch::new("reserve");
        let repo = repo(&s, "shop");
        let config = Config { ports: vec!["APP_PORT".into()], ..Config::default() };
        let mut during = None;
        let (one, _) = add_isolated(&repo, "one", None, &config, |id| {
            let listed = all();
            assert!(!listed[0].root.exists());
            let duplicate = add_isolated(&repo, "One", None, &config, |_| {}).map(drop).unwrap_err().to_string();
            let (two, _) = add_isolated(&repo, "two", None, &config, |_| {}).unwrap();
            rename(id, "First").unwrap();
            during = Some((id, listed, duplicate, two));
        })
        .unwrap();
        let (id, listed, duplicate, two) = during.unwrap();
        assert_eq!((listed.len(), listed[0].id, &listed[0].label), (1, id, &"one".to_string()));
        assert!(matches!(listed[0].phase, Phase::Creating { .. }), "{:?}", listed[0].phase);
        assert!(duplicate.contains("already exists"), "{duplicate}");
        let (a, b) = (one.worktree.as_ref().unwrap(), two.worktree.as_ref().unwrap());
        assert_eq!((a.port, &a.ports), (listed[0].worktree.as_ref().unwrap().port, &listed[0].worktree.as_ref().unwrap().ports));
        assert_ne!(a.port, b.port);
        assert!(a.ports.iter().all(|p| !b.ports.contains(p)));
        let after = all().into_iter().find(|w| w.id == id).unwrap();
        assert_eq!((after.label.as_str(), after.worktree.as_ref().unwrap().branch.is_some()), ("First", true));
        assert!(matches!(after.phase, Phase::Creating { .. }));
    }

    #[test]
    fn a_failed_creation_leaves_nothing_listed() {
        let s = Scratch::new("reserve-fails");
        let empty = s.join("empty");
        fs::create_dir_all(&empty).unwrap();
        run_git(&empty, &["init", "-q"]);
        let mut listed = 0;
        assert!(add_isolated(&empty, "one", None, &Config::default(), |_| listed = all().len()).is_err());
        assert_eq!(listed, 1);
        assert!(all().is_empty());
    }

    #[test]
    fn a_creation_whose_server_died_is_settled() {
        let s = Scratch::new("settle-creating");
        let repo = repo(&s, "shop");
        let (made, _) = add_isolated(&repo, "one", None, &Config::default(), |_| {}).unwrap();
        let ghost = Workspace { id: 9, root: paths::workspaces_dir().join("shop/ghost"), ..made.clone() };
        update(|list| {
            list.push(ghost);
            Ok(())
        })
        .unwrap();
        settle(|pid, _| pid != std::process::id() as i32).unwrap();
        let list = all();
        assert_eq!(list.len(), 1);
        let Phase::SetupFailed { log } = &list[0].phase else { panic!("{:?}", list[0].phase) };
        assert!(fs::read_to_string(log).unwrap().contains('✗'));
    }

    #[test]
    fn an_unreadable_registry_is_left_alone() {
        let s = Scratch::new("garbage");
        let repo = repo(&s, "shop");
        let path = paths::state_dir().join("workspaces.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "not json").unwrap();
        assert!(add_folder(&repo).is_err());
        assert!(add_isolated(&repo, "one", None, &Config::default(), |_| {}).is_err());
        assert!(set_phase(1, Phase::Ready).is_err() && rename(1, "x").is_err() && forget(1).is_err());
        assert!(forget_root(&repo).is_err() && settle(|_, _| false).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "not json");
        assert!(all().is_empty());
        assert!(!paths::workspaces_dir().join("shop/one").exists());
    }
}
