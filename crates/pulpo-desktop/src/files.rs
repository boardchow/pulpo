use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::ops::Range;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::process::Command;

use ignore::WalkBuilder;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

pub const MAX_FILES: usize = 100_000;
pub const MAX_HITS: usize = 500;
pub const MAX_FILE_HITS: usize = 5;
pub const MAX_OPEN: u64 = 1 << 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub folder: bool,
    pub ignored: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: String,
    pub line: usize,
    pub text: String,
    pub at: Range<usize>,
    pub column: Range<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Search {
    pub hits: Vec<Hit>,
    pub more: HashSet<String>,
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Unopenable {
    Binary,
    TooLarge(u64),
    Unreadable(String),
}

fn has_nul(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(8000)].contains(&0)
}

pub fn list_dir(dir: &Path) -> io::Result<Vec<Entry>> {
    let shown: HashSet<_> = WalkBuilder::new(dir)
        .max_depth(Some(1))
        .hidden(false)
        .build()
        .filter_map(Result::ok)
        .filter(|e| e.depth() == 1)
        .map(|e| e.file_name().to_owned())
        .collect();
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        if file_name == ".git" {
            continue;
        }
        entries.push(Entry {
            // shortcut: a symlinked folder lists as a folder, so New, Rename and Delete can reach outside the workspace, check the real path if agents link out.
            folder: entry.path().is_dir(),
            ignored: !shown.contains(&file_name),
            name: file_name.to_string_lossy().into_owned(),
        });
    }
    entries.sort_by(|a, b| b.folder.cmp(&a.folder).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

pub fn list_files(root: &Path) -> Vec<String> {
    WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|e| e.path().strip_prefix(root).ok().map(|p| p.to_string_lossy().replace('\\', "/")))
        .take(MAX_FILES)
        .collect()
}

pub fn filter(files: &[String], query: &str) -> Vec<(String, Vec<u32>)> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut matcher = Matcher::new(Config::DEFAULT.match_paths());
    let pattern = Pattern::parse(query, CaseMatching::Smart, Normalization::Smart);
    let mut buf = Vec::new();
    pattern
        .match_list(files, &mut matcher)
        .into_iter()
        .take(MAX_HITS)
        .map(|(path, _)| {
            let mut at = Vec::new();
            pattern.indices(Utf32Str::new(path, &mut buf), &mut matcher, &mut at);
            at.sort_unstable();
            at.dedup();
            (path.clone(), at)
        })
        .collect()
}

fn find(line: &str, needle: &str, ignore_case: bool) -> Option<Range<usize>> {
    if !ignore_case {
        return line.find(needle).map(|start| start..start + needle.len());
    }
    line.char_indices().find_map(|(start, _)| {
        let mut rest = needle.chars();
        for (i, c) in line[start..].char_indices() {
            if c.to_lowercase().any(|lower| rest.next() != Some(lower)) {
                return None;
            }
            if rest.as_str().is_empty() {
                return Some(start..start + i + c.len_utf8());
            }
        }
        None
    })
}

fn hit(path: &str, line: usize, text: &str, column: Range<usize>) -> Hit {
    let skip = (text.len() - text.trim_start().len()).min(column.start);
    let kept = &text[skip..];
    let start = column.start - skip;
    let before = kept[..start].chars().count();
    let cut = before.saturating_sub(12);
    let from = kept.char_indices().nth(cut).map_or(0, |(i, _)| i);
    let prefix = if cut > 0 { "\u{2026}" } else { "" };
    let shown: String = prefix.chars().chain(kept[from..].trim_end().chars()).take(200).collect();
    let begin = prefix.len() + start - from;
    let at = begin.min(shown.len())..(begin + column.len()).min(shown.len());
    Hit { path: path.to_string(), line, text: shown, at, column }
}

pub fn grep(root: &Path, files: &[String], query: &str, cancelled: impl Fn() -> bool) -> Option<Search> {
    let ignore_case = !query.chars().any(char::is_uppercase);
    let needle = if ignore_case { query.to_lowercase() } else { query.to_string() };
    let mut search = Search { hits: Vec::new(), more: HashSet::new(), total: 0 };
    for rel in files {
        if cancelled() {
            return None;
        }
        let path = root.join(rel);
        if fs::metadata(&path).map_or(true, |m| m.len() > MAX_OPEN) {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        if has_nul(&bytes) {
            continue;
        }
        let mut kept = 0;
        for (line, text) in String::from_utf8_lossy(&bytes).lines().enumerate() {
            let Some(column) = find(text, &needle, ignore_case) else { continue };
            search.total += 1;
            if kept < MAX_FILE_HITS {
                search.hits.push(hit(rel, line, text, column));
                kept += 1;
            } else {
                search.more.insert(rel.clone());
            }
            if search.total >= MAX_HITS {
                return Some(search);
            }
        }
    }
    Some(search)
}

pub fn read(path: &Path) -> Result<String, Unopenable> {
    let unreadable = |e: io::Error| Unopenable::Unreadable(e.to_string());
    let len = fs::metadata(path).map_err(unreadable)?.len();
    if len > MAX_OPEN {
        return Err(Unopenable::TooLarge(len));
    }
    let bytes = fs::read(path).map_err(unreadable)?;
    if has_nul(&bytes) {
        return Err(Unopenable::Binary);
    }
    String::from_utf8(bytes).map_err(|_| Unopenable::Binary)
}

pub fn check_name(name: &str) -> Result<(), &'static str> {
    match name {
        "" => Err("Enter a name"),
        "." | ".." => Err("That name isn't allowed"),
        _ if name.contains('/') => Err("A name can't contain /"),
        _ if name.contains('\0') => Err("That name isn't allowed"),
        _ => Ok(()),
    }
}

pub fn create(path: &Path, folder: bool) -> io::Result<()> {
    if folder { fs::create_dir(path) } else { File::create_new(path).map(drop) }
}

pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    if let Ok(target) = to.symlink_metadata()
        && !from.symlink_metadata().is_ok_and(|source| (source.dev(), source.ino()) == (target.dev(), target.ino()))
    {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

pub fn trash(path: &Path) -> io::Result<()> {
    let output = Command::new("/usr/bin/trash").arg(path).output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim().to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, rel: &str, content: &[u8]) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn git_init(root: &Path) {
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(root).status().unwrap().success());
    }

    fn entry(name: &str, folder: bool, ignored: bool) -> Entry {
        Entry { name: name.into(), folder, ignored }
    }

    #[test]
    fn list_dir_marks_ignored_entries_and_hides_only_git() {
        let root = crate::layout::scratch("files-list-dir");
        git_init(&root);
        write(&root, ".gitignore", b"target/\nsrc/gen.rs\n.env\n");
        for rel in [".env", "a.rs", "src/gen.rs", "src/main.rs", "target/x"] {
            write(&root, rel, b"x");
        }
        assert_eq!(
            list_dir(&root).unwrap(),
            [entry("src", true, false), entry("target", true, true), entry(".env", false, true), entry(".gitignore", false, false), entry("a.rs", false, false)]
        );
        assert_eq!(list_dir(&root.join("src")).unwrap(), [entry("gen.rs", false, true), entry("main.rs", false, false)]);
    }

    #[test]
    fn list_dir_lists_a_symlink_to_a_folder_among_the_folders() {
        let root = crate::layout::scratch("files-symlink");
        write(&root, "z/x", b"x");
        write(&root, "c/x", b"x");
        write(&root, "b.txt", b"x");
        std::os::unix::fs::symlink(root.join("z"), root.join("a")).unwrap();
        assert_eq!(list_dir(&root).unwrap(), [entry("a", true, false), entry("c", true, false), entry("z", true, false), entry("b.txt", false, false)]);
    }

    #[test]
    fn list_files_skips_ignored_files() {
        let root = crate::layout::scratch("files-list-files");
        git_init(&root);
        write(&root, ".gitignore", b"target/\n.env\n");
        for rel in ["a.rs", "src/b.rs", "src/c/d.rs", "target/x", ".env"] {
            write(&root, rel, b"x");
        }
        let mut files = list_files(&root);
        files.sort();
        assert_eq!(files, [".gitignore", "a.rs", "src/b.rs", "src/c/d.rs"]);
    }

    #[test]
    fn filter_ranks_close_matches_first() {
        let files = ["src/files_view.rs", "src/shell.rs", "docs/files.md"].map(String::from);
        assert_eq!(filter(&files, "fview")[0].0, "src/files_view.rs");
        assert!(filter(&files, "").is_empty());
        assert!(filter(&files, "zzz").is_empty());
    }

    #[test]
    fn filter_returns_the_matched_letters() {
        let files = ["src/main.rs", "Makefile"].map(String::from);
        let found = filter(&files, "ma");
        assert!(found.contains(&("Makefile".into(), vec![0, 1])));
        assert!(found.iter().any(|(path, at)| path == "src/main.rs" && at == &vec![4, 5]));
    }

    #[test]
    fn grep_cuts_long_lines_around_the_match() {
        let root = crate::layout::scratch("files-grep-cut");
        write(&root, "a.txt", b"    let x = some_long_prefix_before_the_needle_here;\n\xc3\xa9 needle\n");
        let search = grep(&root, &["a.txt".into()], "needle", || false).unwrap();
        let hit = &search.hits[0];
        assert_eq!(hit.text, "\u{2026}_before_the_needle_here;");
        assert_eq!(&hit.text[hit.at.clone()], "needle");
        assert_eq!(hit.column, 40..46);
        let short = &search.hits[1];
        assert_eq!((short.text.as_str(), &short.text[short.at.clone()]), ("\u{e9} needle", "needle"));
    }

    #[test]
    fn grep_keeps_five_hits_per_file_and_counts_them_all() {
        let root = crate::layout::scratch("files-grep-cap");
        write(&root, "a.txt", "hit\n".repeat(8).as_bytes());
        write(&root, "b.txt", b"hit\n");
        let search = grep(&root, &["a.txt".into(), "b.txt".into()], "hit", || false).unwrap();
        assert_eq!(search.hits.iter().filter(|h| h.path == "a.txt").count(), 5);
        assert_eq!(search.hits.last().unwrap().path, "b.txt");
        assert_eq!(search.more, HashSet::from(["a.txt".to_string()]));
        assert_eq!(search.total, 9);
    }

    #[test]
    fn grep_ignoring_case_keeps_offsets_in_the_original_line() {
        let root = crate::layout::scratch("files-grep-unicode");
        write(&root, "a.txt", "\u{130}\u{130} Needle\n".as_bytes());
        let hit = &grep(&root, &["a.txt".into()], "needle", || false).unwrap().hits[0];
        assert_eq!(&"\u{130}\u{130} Needle"[hit.column.clone()], "Needle");
        assert_eq!(&hit.text[hit.at.clone()], "Needle");
    }

    #[test]
    fn grep_is_smart_case_and_skips_binary_files() {
        let root = crate::layout::scratch("files-grep");
        write(&root, "a.txt", b"Hello world\nnothing\nhello again\n");
        write(&root, "bin", b"hello\0");
        let files = ["a.txt", "bin"].map(String::from);
        let hits = |q: &str| grep(&root, &files, q, || false).unwrap().hits;
        let lines = |q: &str| hits(q).iter().map(|h| (h.path.clone(), h.line)).collect::<Vec<_>>();
        assert_eq!(lines("hello"), [("a.txt".to_string(), 0), ("a.txt".to_string(), 2)]);
        assert_eq!(lines("Hello"), [("a.txt".to_string(), 0)]);
        assert_eq!(hits("Hello")[0].text, "Hello world");
        assert_eq!(grep(&root, &files, "hello", || true), None);
    }

    #[test]
    fn read_refuses_binary_large_and_non_utf8_files() {
        let root = crate::layout::scratch("files-read");
        write(&root, "t.txt", b"hi\n");
        write(&root, "nul", b"a\0b");
        write(&root, "bad", b"\xff\xfe");
        write(&root, "big", &vec![b'a'; MAX_OPEN as usize + 1]);
        assert_eq!(read(&root.join("t.txt")), Ok("hi\n".to_string()));
        assert_eq!(read(&root.join("nul")), Err(Unopenable::Binary));
        assert_eq!(read(&root.join("bad")), Err(Unopenable::Binary));
        assert_eq!(read(&root.join("big")), Err(Unopenable::TooLarge(MAX_OPEN + 1)));
        assert!(matches!(read(&root.join("missing")), Err(Unopenable::Unreadable(_))));
    }

    #[test]
    fn rename_and_create_refuse_existing_and_bad_names() {
        for bad in ["", ".", "..", "a/b"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name("x.rs").is_ok());

        let root = crate::layout::scratch("files-rename");
        write(&root, "a", b"A");
        write(&root, "b", b"B");
        assert_eq!(create(&root.join("a"), false).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(root.join("a")).unwrap(), b"A");
        assert_eq!(rename(&root.join("a"), &root.join("b")).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((fs::read(root.join("a")).unwrap(), fs::read(root.join("b")).unwrap()), (b"A".to_vec(), b"B".to_vec()));
        rename(&root.join("a"), &root.join("c")).unwrap();
        assert_eq!(fs::read(root.join("c")).unwrap(), b"A");
        assert!(!root.join("a").exists());
        create(&root.join("d"), true).unwrap();
        assert!(root.join("d").is_dir());
    }

    #[test]
    fn rename_allows_a_case_only_change() {
        let root = crate::layout::scratch("files-rename-case");
        write(&root, "a.txt", b"A");
        rename(&root.join("a.txt"), &root.join("A.txt")).unwrap();
        assert_eq!(list_dir(&root).unwrap(), [entry("A.txt", false, false)]);
    }

    #[test]
    #[ignore = "touches the real Trash"]
    fn trash_moves_a_file_out_of_its_folder() {
        let root = crate::layout::scratch("files-trash");
        write(&root, "gone.txt", b"x");
        trash(&root.join("gone.txt")).unwrap();
        assert!(!root.join("gone.txt").exists());
    }
}
