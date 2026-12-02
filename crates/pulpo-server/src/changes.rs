use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::SystemTime;

pub const MAX_FILE_PATCH: usize = 1 << 20;

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Comment {
    pub id: u64,
    /// Relative to the workspace folder, as the patch names it.
    pub path: String,
    /// On the old side: the lines were deleted.
    pub deleted: bool,
    /// One-based, inclusive.
    pub first: usize,
    pub last: usize,
    pub text: String,
    /// What the lines said, to follow them.
    pub code: Vec<String>,
    pub outdated: bool,
    /// The local commit whose diff the lines are in, `None` for the branch's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
}

fn run(root: &Path, args: &[&str]) -> Option<(bool, String)> {
    let out = Command::new(crate::scripts::program("git")).arg("--no-optional-locks").args(args).current_dir(root).env("PATH", crate::scripts::path()).output().ok()?;
    Some((out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned()))
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    run(root, args).filter(|(ok, _)| *ok).map(|(_, out)| out.trim().to_string())
}

/// Where a branch left the main one; the main branch itself is HEAD.
pub fn base(root: &Path) -> String {
    let branch = git(root, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let candidates = ["origin/main", "origin/master", "main", "master"];
    let main = git(root, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .or_else(|| candidates.iter().find(|b| git(root, &["rev-parse", "--verify", "--quiet", b]).is_some()).map(|b| b.to_string()));
    main.filter(|m| m.trim_start_matches("origin/") != branch).and_then(|main| git(root, &["merge-base", "HEAD", &main])).unwrap_or_else(|| "HEAD".into())
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Commit {
    pub sha: String,
    pub subject: String,
    pub author: String,
    pub time: i64,
    pub pushed: bool,
}

pub fn commits(root: &Path, base: &str) -> Vec<Commit> {
    if base == "HEAD" {
        return vec![];
    }
    let range = format!("{base}..HEAD");
    let log = git(root, &["log", "--format=%h%x00%an%x00%ct%x00%s", &range, "--", "."]).unwrap_or_default();
    let local = git(root, &["log", "--format=%h", &range, "--not", "--remotes", "--", "."]).unwrap_or_default();
    let parse = |line: &str| {
        let mut parts = line.splitn(4, '\0');
        let sha: String = parts.next()?.into();
        let pushed = !local.lines().any(|l| l == sha);
        Some(Commit { sha, author: parts.next()?.into(), time: parts.next()?.parse().ok()?, subject: parts.next()?.into(), pushed })
    };
    log.lines().filter_map(parse).collect()
}

pub fn head_sha(root: &Path) -> String {
    git(root, &["rev-parse", "HEAD"]).unwrap_or_default()
}

/// Who last changed each line of `path`, at `rev` or in the working tree; `None` for a line not committed yet.
pub fn blame(root: &Path, rev: Option<&str>, path: &str) -> Vec<Option<Commit>> {
    let args = [&["blame", "--porcelain"], rev.as_slice(), &["--", path]].concat();
    match run(root, &args) {
        Some((true, out)) => parse_blame(&out),
        // git blames no file it doesn't track.
        _ if rev.is_none() => fs::read_to_string(root.join(path)).map(|text| vec![None; text.lines().count()]).unwrap_or_default(),
        _ => vec![],
    }
}

fn parse_blame(out: &str) -> Vec<Option<Commit>> {
    let (mut commits, mut sha, mut lines) = (HashMap::<&str, Commit>::new(), "", vec![]);
    for line in out.lines() {
        if line.starts_with('\t') {
            lines.push(commits.get(sha).filter(|_| sha.bytes().any(|b| b != b'0')).cloned());
            continue;
        }
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key.len() >= 40 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
            sha = key;
        }
        let commit = commits.entry(sha).or_insert_with(|| Commit { sha: sha.chars().take(7).collect(), ..Commit::default() });
        match key {
            "author" => commit.author = value.into(),
            "author-time" => commit.time = value.parse().unwrap_or(0),
            "summary" => commit.subject = value.into(),
            _ => {}
        }
    }
    lines
}

fn diff(root: &Path, revs: &[&str]) -> String {
    let args = ["-c", "core.quotepath=false", "diff", "--relative", "--src-prefix=a/", "--dst-prefix=b/", "--no-color", "--no-ext-diff", "--no-renames", "--unified=1000000"];
    run(root, &[&args[..], revs].concat()).map(|(_, out)| out).unwrap_or_default()
}

pub fn commit_patch(root: &Path, sha: &str) -> String {
    cap(&diff(root, &[&format!("{sha}^"), sha]))
}

/// The diff of each untracked file, kept with its modification time and length.
#[derive(Default)]
pub struct Untracked(HashMap<String, ((Option<SystemTime>, u64), String)>);

pub fn patch(root: &Path, base: &str, untracked: &mut Untracked) -> String {
    let mut patch = diff(root, &[base]);
    let listed = git(root, &["ls-files", "--others", "--exclude-standard", "-z"]).unwrap_or_default();
    let mut kept = HashMap::new();
    for path in listed.split('\0').filter(|p| !p.is_empty()) {
        let stamp = fs::metadata(root.join(path)).map(|meta| (meta.modified().ok(), meta.len())).unwrap_or_default();
        let section = match untracked.0.remove(path) {
            Some((was, section)) if was == stamp => section,
            // `--no-index` exits 1 when the files differ, so the status is not checked.
            _ => run(root, &["-c", "core.quotepath=false", "-c", "core.bigFileThreshold=1m", "diff", "--no-index", "--src-prefix=a/", "--dst-prefix=b/", "--no-color", "--no-ext-diff", "--unified=1000000", "--", "/dev/null", path]).map(|(_, out)| out).unwrap_or_default(),
        };
        patch += &section;
        kept.insert(path.to_string(), (stamp, section));
    }
    untracked.0 = kept;
    cap(&patch)
}

fn cap(patch: &str) -> String {
    let mut starts: Vec<usize> = patch.match_indices("diff --git ").map(|(i, _)| i).filter(|&i| i == 0 || patch.as_bytes()[i - 1] == b'\n').collect();
    starts.push(patch.len());
    starts
        .windows(2)
        .map(|w| {
            let section = &patch[w[0]..w[1]];
            match section.len() > MAX_FILE_PATCH {
                true => section.find("\n@@").map_or(section, |i| &section[..=i]),
                false => section,
            }
        })
        .collect()
}

type Side = Vec<(usize, String)>;

/// Each line of the wanted files in patch order: its path, its mark (`+`, `-` or ` `), its [new, old] numbers and its text.
fn walk(patch: &str, wanted: impl Fn(&str) -> bool, mut visit: impl FnMut(&str, char, [usize; 2], &str)) {
    let (mut path, mut at, mut in_hunk) = (String::new(), [1, 1], false);
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            (path, in_hunk) = (String::new(), false);
            if let Some(rest) = line.strip_prefix("diff --git a/") {
                // No renames, so both names are the same.
                path = rest[..rest.len().saturating_sub(3) / 2].to_string();
                if !wanted(&path) {
                    path.clear();
                }
            }
        } else if let (Some(header), false) = (line.strip_prefix("@@ -"), path.is_empty()) {
            let start = |s: &str| s.split([',', ' ']).next().and_then(|n| n.parse().ok()).unwrap_or(1);
            at = [header.split('+').nth(1).map_or(1, start), start(header)];
            in_hunk = true;
        } else if in_hunk {
            let mark = line.chars().next().unwrap_or(' ');
            if mark == '\\' {
                continue;
            }
            visit(&path, mark, at, line.get(1..).unwrap_or_default());
            match mark {
                '+' => at[0] += 1,
                '-' => at[1] += 1,
                _ => at = [at[0] + 1, at[1] + 1],
            }
        }
    }
}

fn sides(patch: &str, wanted: impl Fn(&str) -> bool) -> HashMap<String, [Side; 2]> {
    let mut files: HashMap<String, [Side; 2]> = HashMap::new();
    walk(patch, wanted, |path, mark, [new, old], text| {
        let [new_side, old_side] = files.entry(path.to_string()).or_default();
        if mark != '-' {
            new_side.push((new, text.to_string()));
        }
        if mark != '+' {
            old_side.push((old, text.to_string()));
        }
    });
    files
}

/// The new side's line that follows deleted line `old` of `path`.
pub fn new_line_after(patch: &str, path: &str, old: usize) -> Option<usize> {
    let mut found = None;
    walk(patch, |p| p == path, |_, mark, [new, at], _| {
        if mark == '-' && at == old && found.is_none() {
            found = Some(new);
        }
    });
    found
}

pub fn follow(comments: &mut [Comment], patch: &str) -> bool {
    let files = sides(patch, |path| comments.iter().any(|c| c.path == path));
    let mut moved = false;
    for comment in comments.iter_mut().filter(|c| !c.code.is_empty() && c.commit.is_none()) {
        let before = (comment.first, comment.last, comment.outdated);
        let side = files.get(&comment.path).map(|both| &both[usize::from(comment.deleted)]);
        let n = comment.code.len();
        let matches = |p: &usize| side.is_some_and(|s| s.get(*p..*p + n).is_some_and(|w| w.iter().map(|(_, code)| code).eq(&comment.code)));
        let found = side.and_then(|s| {
            let here = s.iter().position(|(number, _)| *number == comment.first).filter(matches);
            here.or_else(|| match (0..s.len()).filter(matches).take(2).collect::<Vec<_>>()[..] {
                [only] => Some(only),
                _ => None,
            })
        });
        comment.outdated = found.is_none();
        if let (Some(p), Some(side)) = (found, side) {
            (comment.first, comment.last) = (side[p].0, side[p + n - 1].0);
        }
        moved |= before != (comment.first, comment.last, comment.outdated);
    }
    moved
}

pub fn message(comments: &[Comment]) -> String {
    let mut sorted: Vec<&Comment> = comments.iter().collect();
    sorted.sort_by(|a, b| (&a.path, a.first).cmp(&(&b.path, b.first)));
    let one = |c: &Comment| {
        let lines = if c.first == c.last { c.first.to_string() } else { format!("{}-{}", c.first, c.last) };
        let (deleted, outdated) = (if c.deleted { " (deleted)" } else { "" }, if c.outdated { " (outdated)" } else { "" });
        let commit = c.commit.as_ref().map_or(String::new(), |sha| format!(" in commit {sha}"));
        let quoted: String = c.code.iter().map(|l| format!("> {l}\n")).collect();
        format!("{}:{lines}{deleted}{outdated}{commit}\n{quoted}{}", c.path, c.text.trim())
    };
    // Control characters could end a paste early and type into the agent.
    sorted.into_iter().map(one).collect::<Vec<_>>().join("\n\n").chars().filter(|&c| matches!(c, '\n' | '\t') || !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(dir: &Path, args: &[&str]) {
        let out = Command::new("git").args(["-c", "user.email=t@t", "-c", "user.name=t"]).args(args).current_dir(dir).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn repo(name: &str) -> std::path::PathBuf {
        let dir = crate::scratch(name);
        g(&dir, &["init", "-q", "-b", "main"]);
        dir
    }

    fn commit(dir: &Path, file: &str, text: &str) {
        std::fs::write(dir.join(file), text).unwrap();
        g(dir, &["add", "-A"]);
        g(dir, &["commit", "-qm", file]);
    }

    fn comment(path: &str, first: usize, last: usize, code: &[&str]) -> Comment {
        Comment { id: 1, path: path.into(), deleted: false, first, last, text: "note".into(), code: code.iter().map(|l| l.to_string()).collect(), outdated: false, commit: None }
    }

    #[test]
    fn the_default_branch_shows_only_uncommitted_changes() {
        let dir = repo("changes-default");
        commit(&dir, "kept.txt", "kept\n");
        commit(&dir, "a.txt", "one\n");
        g(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        std::fs::write(dir.join("a.txt"), "two\n").unwrap();
        std::fs::write(dir.join("new.txt"), "new\n").unwrap();
        let patch = patch(&dir, &base(&dir), &mut Untracked::default());
        assert_eq!(base(&dir), "HEAD");
        assert!(patch.contains("diff --git a/a.txt b/a.txt") && patch.contains("diff --git a/new.txt b/new.txt"));
        assert!(!patch.contains("kept.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_branch_diffs_against_its_merge_base() {
        let dir = repo("changes-branch");
        commit(&dir, "a.txt", "a\n");
        g(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        g(&dir, &["checkout", "-qb", "feat"]);
        commit(&dir, "feat.txt", "f\n");
        g(&dir, &["checkout", "-q", "main"]);
        commit(&dir, "other.txt", "o\n");
        g(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        g(&dir, &["checkout", "-q", "feat"]);
        let patch = patch(&dir, &base(&dir), &mut Untracked::default());
        assert!(patch.contains("feat.txt") && !patch.contains("other.txt") && !patch.contains("a.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_repo_without_origin_diffs_against_main() {
        let dir = repo("changes-no-origin");
        commit(&dir, "a.txt", "a\n");
        g(&dir, &["checkout", "-qb", "feat"]);
        commit(&dir, "feat.txt", "f\n");
        let patch = patch(&dir, &base(&dir), &mut Untracked::default());
        assert!(patch.contains("feat.txt") && !patch.contains("a.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_huge_file_keeps_only_its_header() {
        let dir = repo("changes-huge");
        commit(&dir, "small.txt", "a\n");
        commit(&dir, "big.txt", "a\n");
        std::fs::write(dir.join("small.txt"), "b\n").unwrap();
        let huge = "x\n".repeat(MAX_FILE_PATCH / 2 + 1);
        std::fs::write(dir.join("big.txt"), &huge).unwrap();
        std::fs::write(dir.join("new.txt"), &huge).unwrap();
        let patch = patch(&dir, &base(&dir), &mut Untracked::default());
        let section = |name: &str| patch.split("diff --git ").find(|s| s.starts_with(&format!("a/{name}"))).unwrap().to_string();
        let big = section("big.txt");
        assert!(big.contains("+++ b/big.txt") && !big.contains("@@"));
        assert!(section("new.txt").contains("Binary files") && section("new.txt").len() < 200);
        assert!(section("small.txt").contains("@@") && section("small.txt").contains("+b"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_subfolder_shows_its_own_changes_relative_to_itself() {
        let dir = repo("changes-subfolder");
        std::fs::create_dir(dir.join("sub")).unwrap();
        commit(&dir, "sub/a.txt", "a\n");
        commit(&dir, "top.txt", "t\n");
        std::fs::write(dir.join("sub/a.txt"), "b\n").unwrap();
        std::fs::write(dir.join("top.txt"), "u\n").unwrap();
        std::fs::write(dir.join("sub/new.txt"), "n\n").unwrap();
        let patch = patch(&dir.join("sub"), &base(&dir.join("sub")), &mut Untracked::default());
        assert!(patch.contains("diff --git a/a.txt b/a.txt") && patch.contains("diff --git a/new.txt b/new.txt"));
        assert!(!patch.contains("top.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn binary_and_invalid_utf8_files_still_parse() {
        let dir = repo("changes-binary");
        commit(&dir, "a.txt", "a\n");
        std::fs::write(dir.join("nul.bin"), b"a\0b").unwrap();
        std::fs::write(dir.join("ff.txt"), b"a\xff\nb\n").unwrap();
        let patch = patch(&dir, &base(&dir), &mut Untracked::default());
        assert!(patch.contains("nul.bin") && patch.contains("ff.txt"));
        follow(&mut [comment("ff.txt", 1, 1, &["a"])], &patch);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_with_a_quoted_header_does_not_disturb_its_neighbours() {
        let dir = repo("changes-quoted");
        commit(&dir, "a.txt", "one\ntwo\n");
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("é.txt"), "two\n").unwrap();
        std::fs::write(dir.join("t\"q.txt"), "two\n").unwrap();
        let patch = patch(&dir, &base(&dir), &mut Untracked::default());
        assert!(patch.contains("diff --git a/é.txt b/é.txt"));
        let mut comments = [comment("a.txt", 2, 2, &["two"]), comment("é.txt", 1, 1, &["two"])];
        assert!(!follow(&mut comments, &patch));
        assert!(comments.iter().all(|c| !c.outdated));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reuses_the_diff_of_an_untracked_file_until_it_changes() {
        let dir = repo("changes-untracked");
        commit(&dir, "a.txt", "one\n");
        std::fs::write(dir.join("new.txt"), "two\n").unwrap();
        let mut untracked = Untracked::default();
        assert!(patch(&dir, "HEAD", &mut untracked).contains("+two"));
        untracked.0.get_mut("new.txt").unwrap().1 = "diff --git a/new.txt b/new.txt\nMARKER\n".into();
        assert!(patch(&dir, "HEAD", &mut untracked).contains("MARKER"));
        std::fs::write(dir.join("new.txt"), "three\n").unwrap();
        let after = patch(&dir, "HEAD", &mut untracked);
        assert!(!after.contains("MARKER") && after.contains("+three"), "{after}");
        std::fs::remove_file(dir.join("new.txt")).unwrap();
        patch(&dir, "HEAD", &mut untracked);
        assert!(untracked.0.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    const MOVED: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,4 +1,7 @@\n+x\n+y\n+z\n one\n two\n three\n four\n";

    #[test]
    fn a_comment_follows_its_moved_lines() {
        let mut comments = [comment("a.rs", 2, 3, &["two", "three"])];
        assert!(follow(&mut comments, MOVED));
        assert_eq!((comments[0].first, comments[0].last, comments[0].outdated), (5, 6, false));
        assert!(!follow(&mut comments, MOVED));
    }

    #[test]
    fn a_deleted_line_maps_to_the_new_line_after_it() {
        let patch = "diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1,1 +1,1 @@\n-z\n+z\ndiff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,4 +1,4 @@\n one\n-two\n-three\n+deux\n+trois\n four\n";
        assert_eq!(new_line_after(patch, "a.rs", 2), Some(2));
        assert_eq!(new_line_after(patch, "a.rs", 3), Some(2));
        assert_eq!(new_line_after(patch, "a.rs", 1), None, "line 1 was kept, not deleted");
        assert_eq!(new_line_after(patch, "c.rs", 1), None);
    }

    #[test]
    fn a_comment_whose_lines_changed_is_outdated() {
        let patch = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,3 @@\n dup\n-old\n+new\n dup\n";
        let mut comments = [comment("a.rs", 2, 2, &["old"]), comment("a.rs", 9, 9, &["dup"]), comment("gone.rs", 1, 1, &["dup"])];
        assert!(follow(&mut comments, patch));
        assert!(comments.iter().all(|c| c.outdated));
        assert_eq!((comments[0].first, comments[1].first), (2, 9));
        let mut on_a_commit = [Comment { commit: Some("abc1234".into()), ..comment("a.rs", 2, 2, &["old"]) }];
        assert!(!follow(&mut on_a_commit, patch) && !on_a_commit[0].outdated, "a commit's diff never changes");
    }

    #[test]
    fn the_message_quotes_each_comment_in_file_order() {
        let mut b = comment("b.rs", 5, 5, &["let b = 1;"]);
        b.text = " fix it \n".into();
        let mut deleted = comment("a.rs", 12, 14, &["old one", "old two"]);
        deleted.deleted = true;
        let mut outdated = comment("a.rs", 3, 3, &["x"]);
        outdated.outdated = true;
        outdated.text = "bad\x1b[31m".into();
        let mut committed = comment("c.rs", 1, 1, &["c"]);
        committed.commit = Some("abc1234".into());
        assert_eq!(
            message(&[b, deleted, outdated, committed]),
            "a.rs:3 (outdated)\n> x\nbad[31m\n\na.rs:12-14 (deleted)\n> old one\n> old two\nnote\n\nb.rs:5\n> let b = 1;\nfix it\n\nc.rs:1 in commit abc1234\n> c\nnote"
        );
    }

    #[test]
    fn a_branch_lists_its_commits_newest_first() {
        let dir = repo("changes-commits-list");
        commit(&dir, "a.txt", "a\n");
        g(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        g(&dir, &["checkout", "-qb", "feat"]);
        commit(&dir, "one.txt", "1\n");
        g(&dir, &["update-ref", "refs/remotes/origin/feat", "HEAD"]);
        commit(&dir, "two.txt", "2\n");
        let list = commits(&dir, &base(&dir));
        assert_eq!(list.iter().map(|c| (c.subject.as_str(), c.pushed)).collect::<Vec<_>>(), [("two.txt", false), ("one.txt", true)]);
        assert_eq!((list[0].author.as_str(), list[0].sha.len() >= 7), ("t", true));
        let shown = commit_patch(&dir, &list[1].sha);
        assert!(shown.contains("diff --git a/one.txt b/one.txt") && !shown.contains("two.txt") && !shown.contains("a.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn blame_names_each_lines_commit() {
        let dir = repo("changes-blame");
        commit(&dir, "a.txt", "one\n\n");
        commit(&dir, "b.txt", "b\n");
        std::fs::write(dir.join("a.txt"), "one\n\nthree\n").unwrap();
        let subjects = |rev| blame(&dir, rev, "a.txt").iter().map(|c| c.as_ref().map(|c| (c.subject.clone(), c.author.clone(), c.sha.len()))).collect::<Vec<_>>();
        let a = Some(("a.txt".to_string(), "t".to_string(), 7));
        assert_eq!(subjects(None), [a.clone(), a.clone(), None], "an empty line counts, an uncommitted one has no commit");
        assert_eq!(subjects(Some("HEAD~1")), [a.clone(), a]);
        assert!(blame(&dir, None, "missing.txt").is_empty());
        std::fs::write(dir.join("new.txt"), "n\nm\n").unwrap();
        assert_eq!(blame(&dir, None, "new.txt"), [None, None]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_default_branch_has_no_commits_to_list() {
        let dir = repo("changes-commits-default");
        commit(&dir, "a.txt", "a\n");
        commit(&dir, "b.txt", "b\n");
        g(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        assert!(commits(&dir, &base(&dir)).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_subfolder_lists_only_commits_touching_it() {
        let dir = repo("changes-commits-subfolder");
        std::fs::create_dir(dir.join("sub")).unwrap();
        commit(&dir, "sub/a.txt", "a\n");
        g(&dir, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
        g(&dir, &["checkout", "-qb", "feat"]);
        commit(&dir, "top.txt", "t\n");
        commit(&dir, "sub/b.txt", "b\n");
        let list = commits(&dir.join("sub"), &base(&dir.join("sub")));
        assert_eq!(list.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(), ["sub/b.txt"]);
        assert!(commit_patch(&dir.join("sub"), &list[0].sha).contains("diff --git a/b.txt b/b.txt"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
