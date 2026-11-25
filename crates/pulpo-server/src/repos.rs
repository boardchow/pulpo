use std::path::{Path, PathBuf};

pub fn discover(home: &Path) -> Vec<PathBuf> {
    const SKIP: &[&str] =
        &["Library", "Applications", "Pictures", "Music", "Movies", "node_modules", "target", "vendor", "dist", "build"];
    const MAX_DEPTH: usize = 5;
    let registered = crate::projects::registered();
    let mut found = Vec::new();
    let mut stack = vec![(home.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        // Linked worktrees and submodules have a .git file; only count real repositories.
        if depth > 0 && dir.join(".git").is_dir() {
            if !registered.contains(&dir) {
                found.push(dir);
            }
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if depth < MAX_DEPTH
                && !name.starts_with('.')
                && !SKIP.contains(&name.as_ref())
                && entry.file_type().is_ok_and(|t| t.is_dir())
            {
                stack.push((entry.path(), depth + 1));
            }
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch;

    #[test]
    fn finds_repositories_but_not_worktrees_or_skipped_folders() {
        let home = scratch("repos");
        crate::paths::use_test_root(&home.join("root"));
        for dir in ["code/one/.git", "code/one/inner/.git", "node_modules/three/.git", ".hidden/four/.git"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        std::fs::create_dir_all(home.join("code/two")).unwrap();
        std::fs::write(home.join("code/two/.git"), "gitdir: elsewhere").unwrap();
        assert_eq!(discover(&home), vec![home.join("code/one")]);
    }
}
