use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").args(args).current_dir(dir).env("PATH", crate::scripts::path()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

pub fn toplevel(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"]).ok().map(|out| PathBuf::from(out.trim()))
}

/// With an empty first commit, for workspaces to branch off.
pub fn init(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
    let branch = git(dir, &["config", "--get", "init.defaultBranch"]).map_or("main".into(), |b| b.trim().to_string());
    if let Err(e) = git(dir, &["init", "-q", "-b", &branch]) {
        let _ = std::fs::remove_dir(dir);
        return Err(format!("git init failed: {e}"));
    }
    // Without it, git makes up an email from the Mac's name.
    git(dir, &["-c", "user.useConfigOnly=true", "commit", "-q", "--allow-empty", "-m", "Initial commit"])
        .map(drop)
        .map_err(|e| format!("no first commit, so no workspaces yet: {}", e.lines().last().unwrap_or_default()))
}

pub fn main_repo(dir: &Path) -> Option<PathBuf> {
    let common = git(dir, &["rev-parse", "--path-format=absolute", "--git-common-dir"]).ok()?;
    let common = PathBuf::from(common.trim());
    match common.file_name() {
        Some(name) if name == ".git" => common.parent().map(Path::to_path_buf),
        _ => toplevel(dir),
    }
}

pub fn worktrees(repo: &Path) -> Vec<PathBuf> {
    git(repo, &["worktree", "list", "--porcelain"])
        .map(|out| out.lines().filter_map(|l| l.strip_prefix("worktree ")).map(PathBuf::from).collect())
        .unwrap_or_default()
}

pub fn branch(root: &Path) -> Option<String> {
    git(root, &["symbolic-ref", "--short", "-q", "HEAD"]).ok().map(|b| b.trim().to_string()).filter(|b| !b.is_empty())
}

/// The branch, or the short commit when HEAD is detached.
pub fn head(root: &Path) -> Option<String> {
    branch(root).or_else(|| git(root, &["rev-parse", "--short", "HEAD"]).ok().map(|c| c.trim().to_string()).filter(|c| !c.is_empty()))
}

/// The open pull request of the checked-out branch, as its number and link, from `gh`.
pub fn pull_request(root: &Path) -> Option<(u64, String)> {
    // An app opened from Finder has launchd's bare PATH, without gh.
    crate::scripts::capture_login_env();
    let out = Command::new("gh").args(["pr", "view", "--json", "number,url,state"]).current_dir(root).env("PATH", crate::scripts::path()).env("GH_PROMPT_DISABLED", "1").output().ok()?;
    out.status.success().then(|| parse_pull_request(&out.stdout)).flatten()
}

fn parse_pull_request(json: &[u8]) -> Option<(u64, String)> {
    let pr: serde_json::Value = serde_json::from_slice(json).ok()?;
    (pr["state"] == "OPEN").then_some(())?;
    Some((pr["number"].as_u64()?, pr["url"].as_str()?.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_makes_a_repository_in_a_new_folder() {
        let dir = std::env::temp_dir().join(format!("pulpo-init-{}", std::process::id())).join("new");
        match init(&dir) {
            Ok(()) => assert!(git(&dir, &["rev-parse", "HEAD"]).is_ok()),
            Err(e) => assert!(e.starts_with("no first commit")),
        }
        let branch = git(&dir, &["config", "--get", "init.defaultBranch"]).map_or("main".into(), |b| b.trim().to_string());
        assert_eq!(git(&dir, &["symbolic-ref", "--short", "HEAD"]).unwrap().trim(), branch);
        assert_eq!(main_repo(&dir).unwrap().canonicalize().unwrap(), dir.canonicalize().unwrap());
        std::fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    #[test]
    fn reads_the_pull_request_gh_prints() {
        assert_eq!(parse_pull_request(br#"{"number":88,"url":"https://github.com/o/r/pull/88","state":"OPEN"}"#), Some((88, "https://github.com/o/r/pull/88".into())));
        assert_eq!(parse_pull_request(br#"{"number":88,"url":"https://github.com/o/r/pull/88","state":"CLOSED"}"#), None, "a closed one is gone");
        assert_eq!(parse_pull_request(b"no pull requests found"), None);
        assert_eq!(parse_pull_request(br#"{"number":88}"#), None);
    }

    #[test]
    fn head_is_the_branch_or_the_short_commit_when_detached() {
        let dir = std::env::temp_dir().join(format!("pulpo-head-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(head(&std::env::temp_dir()), None);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "trunk"]).unwrap();
        git(&dir, &["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "first"]).unwrap();
        assert_eq!(head(&dir).as_deref(), Some("trunk"));
        let commit = git(&dir, &["rev-parse", "--short", "HEAD"]).unwrap();
        git(&dir, &["checkout", "-q", "--detach"]).unwrap();
        assert_eq!(head(&dir), Some(commit.trim().to_string()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
