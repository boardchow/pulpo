//! The workspaces Pulpo makes: a git worktree per task, with its own branch, ports, containers and database.

use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use ignore::gitignore::GitignoreBuilder;
use serde::{Deserialize, Serialize};

use crate::paths;

const FIRST_PORT: u16 = 30000;
pub(crate) const BLOCK: u16 = 10;
const COMPOSE_FILES: [&str; 4] = ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];
const COMPOSE_OVERRIDES: [&str; 4] = ["compose.override.yaml", "compose.override.yml", "docker-compose.override.yaml", "docker-compose.override.yml"];
const CLONE_NOFOLLOW: u32 = 1;
const DEFAULT_INCLUDE: [&str; 5] = [".env", ".env.*", "!.env.example", "!.env.sample", "!.env.template"];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Worktree {
    pub name: String,
    pub repo: PathBuf,
    pub root: PathBuf,
    pub project: String,
    pub main_project: String,
    pub ports: Vec<(String, u16)>,
    pub images: Vec<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub made_branch: bool,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub compose_file: Option<String>,
}

#[derive(Default, Debug, PartialEq, Clone)]
pub struct Config {
    pub ports: Vec<String>,
    pub images: Vec<String>,
    pub db: String,
    pub db_service: String,
    pub fresh: String,
    pub setup: String,
    pub teardown: String,
    pub include: Vec<String>,
    pub branch_prefix: String,
}

/// `None` says nothing; an empty value turns a guess off.
#[derive(Deserialize, Default, Debug, PartialEq)]
#[serde(default)]
struct Layer {
    ports: Option<Vec<String>>,
    images: Option<Vec<String>>,
    db: Option<String>,
    db_service: Option<String>,
    fresh: Option<String>,
    setup: Option<String>,
    teardown: Option<String>,
    include: Option<Vec<String>>,
    branch_prefix: Option<String>,
}

#[derive(Default, Debug, PartialEq)]
pub struct Guess {
    pub ports: Vec<String>,
    pub images: Vec<String>,
    pub db: Option<(String, String)>,
    pub warnings: Vec<String>,
}

/// A line scan, not a YAML parser: it expects the usual layout.
pub fn guess(compose: &str) -> Guess {
    let mut guess = Guess::default();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let (mut section, mut service_indent, mut service) = (String::new(), None, String::new());
    let (mut has_build, mut has_image) = (false, false);
    let mut ports_indent: Option<usize> = None;
    let finish = |service: &str, has_build: bool, has_image: bool, guess: &mut Guess| {
        if has_build && !has_image && !service.is_empty() {
            guess.images.push(service.to_string());
        }
    };
    for line in compose.lines() {
        let text = line.trim();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let at = indent(line);
        if at == 0 {
            finish(&service, has_build, has_image, &mut guess);
            (service, has_build, has_image, ports_indent, service_indent) = (String::new(), false, false, None, None);
            section = text.trim_end_matches(':').to_string();
            continue;
        }
        if section == "volumes" && text.starts_with("name:") {
            guess.warnings.push(format!("a volume has a fixed name ({}): workspaces would share it", value(text)));
        }
        if section != "services" {
            continue;
        }
        if service_indent.is_none_or(|s| at <= s) && text.ends_with(':') && !text.starts_with('-') {
            finish(&service, has_build, has_image, &mut guess);
            service_indent = Some(at);
            service = text.trim_end_matches(':').to_string();
            (has_build, has_image, ports_indent) = (false, false, None);
            continue;
        }
        if let Some(p) = ports_indent {
            if at > p && text.starts_with('-') {
                port(&service, text.trim_start_matches('-').trim(), &mut guess);
                continue;
            }
            ports_indent = None;
        }
        let key = text.split(':').next().unwrap_or("");
        match key {
            "build" => has_build = true,
            "image" => {
                has_image = true;
                let image = value(text);
                let engine = ["mysql", "mariadb", "postgres", "postgis"].into_iter().find(|e| image.contains(e));
                if let Some(engine) = engine
                    && guess.db.is_none()
                {
                    let engine = if engine == "mariadb" { "mysql" } else if engine == "postgis" { "postgres" } else { engine };
                    guess.db = Some((service.clone(), engine.to_string()));
                }
            }
            "container_name" => guess.warnings.push(format!("{service} has a fixed container name ({}): two workspaces can't both run it", value(text))),
            "ports" => ports_indent = Some(at),
            _ => {}
        }
    }
    finish(&service, has_build, has_image, &mut guess);
    guess.ports.dedup();
    guess
}

fn port(service: &str, entry: &str, guess: &mut Guess) {
    let entry = entry.trim_matches(|c| c == '\'' || c == '"');
    let host = entry.rsplit_once(':').map_or("", |(host, _)| host);
    if let Some(start) = host.find("${") {
        let var: String = host[start + 2..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
        if !var.is_empty() && !guess.ports.contains(&var) {
            guess.ports.push(var);
        }
    } else if !host.is_empty() {
        guess.warnings.push(format!("{service} publishes fixed port {host}: two workspaces can't both run it"));
    }
}

fn value(text: &str) -> String {
    text.split_once(':').map_or("", |(_, v)| v).trim().trim_matches(|c| c == '\'' || c == '"').to_string()
}

pub fn compose_file(dir: &Path) -> Option<PathBuf> {
    COMPOSE_FILES.iter().map(|f| dir.join(f)).find(|p| p.is_file())
}

pub fn compose_project(dir: &Path) -> String {
    dotenv(dir, "COMPOSE_PROJECT_NAME").unwrap_or_else(|| project_name(&dir.file_name().unwrap_or_default().to_string_lossy()))
}

fn dotenv(dir: &Path, name: &str) -> Option<String> {
    let env = fs::read_to_string(dir.join(".env")).ok()?;
    env.lines()
        .find_map(|l| l.trim().strip_prefix(name)?.strip_prefix('=').map(|v| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string()))
        .filter(|v| !v.is_empty())
}

fn compose_files(dir: &Path) -> Vec<PathBuf> {
    if let Some(list) = dotenv(dir, "COMPOSE_FILE") {
        let separator = dotenv(dir, "COMPOSE_PATH_SEPARATOR").unwrap_or_else(|| ":".into());
        return list.split(separator.as_str()).filter(|f| !f.is_empty()).map(|f| dir.join(f)).collect();
    }
    let overrides = COMPOSE_OVERRIDES.iter().map(|f| dir.join(f)).filter(|p| p.is_file());
    compose_file(dir).into_iter().chain(overrides).collect()
}

fn project_name(name: &str) -> String {
    name.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect()
}

pub fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars().map(|c| c.to_ascii_lowercase()) {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' { c } else { '-' };
        if c != '-' || !slug.ends_with('-') {
            slug.push(c);
        }
    }
    slug.trim_matches('-').to_string()
}

fn settings_file(dir: PathBuf, repo: &Path) -> PathBuf {
    dir.join("repos").join(format!("{}.toml", repo.file_name().unwrap_or_default().to_string_lossy()))
}

pub fn config_path(repo: &Path) -> PathBuf {
    settings_file(paths::config_dir(), repo)
}

pub fn config(repo: &Path, checkout: &Path) -> Result<(Config, Vec<String>)> {
    let compose = compose_file(repo).map(|f| fs::read_to_string(f).unwrap_or_default());
    let guessed = compose.as_deref().map(guess).unwrap_or_default();
    let (db_service, db) = guessed.db.clone().unwrap_or_default();
    let rails = checkout.join("bin/rails").is_file();
    // After the copy too: main's database is at main's migrations, the
    // workspace's code at the default branch's (`db:prepare` does what's due).
    // `run`, not `exec`: it needs no server up.
    let setup = if rails && guessed.images.iter().any(|s| s == "app") {
        "docker compose run --rm -T app bin/rails db:prepare".to_string()
    } else if compose.is_none() {
        install(checkout)
    } else {
        String::new()
    };
    let include = if rails { vec!["config/master.key".to_string(), "config/credentials/*.key".to_string()] } else { Vec::new() };
    let mut config = Config { ports: guessed.ports.clone(), images: guessed.images.clone(), db, db_service, setup, include, ..Config::default() };
    let warnings = guessed.warnings;

    let path = config_path(repo);
    let pulpos = settings_file(paths::pulpo_config_dir(), repo);
    let source = if !path.exists() && pulpos.is_file() { pulpos } else { path.clone() };
    match fs::read_to_string(&source) {
        Ok(text) => {
            let mut mine: Layer = toml::from_str(&text).with_context(|| format!("reading {}", source.display()))?;
            // The first worktree release wrote every line: its empty values meant nothing.
            if text.contains("compose file; edit freely.") {
                mine.forget_empty();
            }
            config.overlay(mine);
        }
        Err(_) => {
            fs::create_dir_all(path.parent().expect("has a parent"))?;
            fs::write(&path, starter(&config))?;
        }
    }
    Ok((config, warnings))
}

impl Layer {
    fn forget_empty(&mut self) {
        for text in [&mut self.db, &mut self.db_service, &mut self.fresh, &mut self.setup, &mut self.teardown, &mut self.branch_prefix] {
            if text.as_deref() == Some("") {
                *text = None;
            }
        }
        for list in [&mut self.ports, &mut self.images, &mut self.include] {
            if list.as_ref().is_some_and(Vec::is_empty) {
                *list = None;
            }
        }
    }
}

impl Config {
    fn overlay(&mut self, layer: Layer) {
        let set = |mine: &mut String, theirs: Option<String>| {
            if let Some(theirs) = theirs {
                *mine = theirs;
            }
        };
        if let Some(ports) = layer.ports {
            self.ports = ports;
        }
        if let Some(images) = layer.images {
            self.images = images;
        }
        self.include.extend(layer.include.unwrap_or_default());
        set(&mut self.db, layer.db);
        set(&mut self.db_service, layer.db_service);
        set(&mut self.fresh, layer.fresh);
        set(&mut self.setup, layer.setup);
        set(&mut self.teardown, layer.teardown);
        set(&mut self.branch_prefix, layer.branch_prefix);
    }
}

fn install(dir: &Path) -> String {
    let has = |f: &str| dir.join(f).is_file();
    let js = [
        ("pnpm-lock.yaml", "pnpm install --frozen-lockfile"),
        ("yarn.lock", "yarn install --frozen-lockfile"),
        ("bun.lock", "bun install --frozen-lockfile"),
        ("bun.lockb", "bun install --frozen-lockfile"),
        ("package-lock.json", "npm ci"),
    ]
    .into_iter()
    .find(|(lock, _)| has(lock))
    .map(|(_, command)| command);
    let steps = [has("Gemfile.lock").then_some("bundle install"), js, has("uv.lock").then_some("uv sync")];
    steps.into_iter().flatten().collect::<Vec<_>>().join(" && ")
}

fn starter(c: &Config) -> String {
    let list = |items: &[String]| items.iter().map(|i| format!("{i:?}")).collect::<Vec<_>>().join(", ");
    format!(
        "# How Pulpo sets up a workspace of this repository: a git worktree on its
# own branch, with its own ports and Docker project. Below, each setting as
# Pulpo found it when writing this file (guessed from the compose file and
# lockfiles). Uncomment one to set it; an empty value (\"\" or []) turns
# it off, but for include.

# Main's ignored files each workspace gets (gitignore patterns), added to its
# .env files, those .worktreeinclude names and these found ones: [{}].
# \"!pattern\" leaves one out; [] adds nothing.
# include = []

# Port variables of the compose file; each workspace gets its own ports.
# ports = [{}]
# Services main builds: their images are reused instead of built again.
# images = [{}]
# How main's database is copied into the workspace: mysql, postgres or \"\" for no copy.
# db = {:?}
# db_service = {:?}
# Run instead when main has no database to copy.
# fresh = {:?}
# Run at the end of the setup, and before a workspace is removed.
# setup = {:?}
# teardown = {:?}
# A workspace's branch is <branch_prefix>/<name>; \"\" for git's name.
# branch_prefix = {:?}
",
        list(&c.include),
        list(&c.ports),
        list(&c.images),
        c.db,
        c.db_service,
        c.fresh,
        c.setup,
        c.teardown,
        c.branch_prefix
    )
}

/// FNV-1a: the same in every build, unlike std's hasher.
pub(crate) fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100000001b3))
}

fn allocate(taken: &BTreeSet<u16>, count: usize, free: impl Fn(u16) -> bool) -> Option<Vec<u16>> {
    let blocks = (count as u16).div_ceil(BLOCK).max(1);
    (0..1000u16).map(|k| FIRST_PORT + k * BLOCK).find_map(|base| {
        let ports: Vec<u16> = (base..base + blocks * BLOCK).take(count).collect();
        (ports.iter().all(|p| !taken.contains(p) && free(*p))).then_some(ports)
    })
}

fn port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// What a workspace holds before git makes it: its folder, Compose project and ports.
pub fn reserve(repo: &Path, name: &str, config: &Config, taken: &BTreeSet<u16>) -> Result<Worktree> {
    // Lowercase: Compose project names are, and two workspaces mustn't share one.
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_') {
        bail!("a workspace name is lowercase letters, digits, - and _");
    }
    let ports = allocate(taken, BLOCK as usize + config.ports.len(), port_free).context("no free ports from 30000 up")?;
    let main_project = compose_project(repo);
    Ok(Worktree {
        name: name.to_string(),
        repo: repo.to_path_buf(),
        root: root_of(repo, name),
        project: project_name(&format!("{main_project}-{name}")),
        main_project,
        ports: config.ports.iter().cloned().zip(ports[BLOCK as usize..].iter().copied()).collect(),
        images: config.images.clone(),
        port: Some(ports[0]),
        ..Worktree::default()
    })
}

pub fn create(reserved: Worktree, branch: Option<&str>, config: &Config) -> Result<(Worktree, Vec<String>)> {
    let (repo, root) = (reserved.repo.as_path(), reserved.root.as_path());
    if git(repo, &["rev-parse", "-q", "--verify", "HEAD"], None).is_err() {
        bail!("the repository has no commit yet: make one first");
    }
    if root.exists() {
        bail!("{} already exists", root.display());
    }
    let (from, mut notes) = base(repo);
    let start = git(repo, &["rev-parse", "--verify", &format!("{from}^{{commit}}")], None)?;
    let branch = match branch {
        Some(branch) => git(repo, &["check-ref-format", "--branch", branch], None).map_err(|_| anyhow::anyhow!("{branch} isn't a valid branch name"))?,
        None => branch_name(repo, &reserved.name, &config.branch_prefix),
    };
    let made_branch = match git(repo, &["rev-parse", "-q", "--verify", &format!("refs/heads/{branch}")], None) {
        Ok(tip) if tip == start => false,
        Ok(_) => bail!("branch {branch} exists already, with commits of its own: pick another name"),
        Err(_) => true,
    };
    fs::create_dir_all(root.parent().expect("has a parent"))?;
    let path = root.to_string_lossy().into_owned();
    let mut add = vec!["worktree", "add", "--lock", "--reason", "a Pulpo workspace"];
    if made_branch {
        add.extend(["-b", branch.as_str(), path.as_str(), start.as_str()]);
    } else {
        add.extend([path.as_str(), branch.as_str()]);
    }
    // Hooks (post-checkout, LFS) can fail on their own: the worktree is there or it isn't.
    let added = git(repo, &add, None);
    if !root.join(".git").is_file() {
        // Only ours: git won't delete a branch checked out elsewhere.
        if made_branch {
            let _ = git(repo, &["branch", "-D", &branch], None);
        }
        bail!("git worktree add failed: {:#}", added.err().unwrap_or_else(|| anyhow::anyhow!("no worktree")));
    }
    if let Err(e) = added {
        notes.push(format!("! git worktree add: {e:#}"));
    }
    notes.extend(include(repo, root, &config.include));
    let compose_file = match compose_override(repo, root, &reserved.project) {
        Ok(files) => files,
        Err(e) => {
            notes.push(format!("! git won't work in its containers: {e:#}"));
            None
        }
    };
    if compose_file.is_some() && fs::read_to_string(root.join("Makefile")).is_ok_and(|m| m.contains("compose -f")) {
        notes.push("! the Makefile names compose files with -f: those commands don't see main's .git".into());
    }
    Ok((Worktree { branch: Some(branch), made_branch, start: Some(start), compose_file, ..reserved }, notes))
}

pub(crate) fn undo(wt: &Worktree) {
    let _ = git(&wt.repo, &["worktree", "remove", "--force", "--force", &wt.root.to_string_lossy()], None);
    if let (true, Some(branch), Some(start)) = (wt.made_branch, &wt.branch, &wt.start) {
        let tip = git(&wt.repo, &["rev-parse", "-q", "--verify", &format!("refs/heads/{branch}")], None).ok();
        if tip.as_ref() == Some(start) {
            let _ = git(&wt.repo, &["branch", "-q", "-D", branch], None);
        }
    }
    if wt.compose_file.is_some() {
        let _ = fs::remove_file(override_path(&wt.repo, &wt.project));
    }
}

pub fn root_of(repo: &Path, name: &str) -> PathBuf {
    paths::workspaces_dir().join(repo.file_name().unwrap_or_default()).join(name)
}

/// No terminal to ask on: `setsid` keeps ssh from opening the controlling one.
fn git(dir: &Path, args: &[&str], limit: Option<Duration>) -> Result<String> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args).env("GIT_TERMINAL_PROMPT", "0").env("PATH", crate::scripts::path());
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = command.spawn().context("running git")?;
    if let Some(limit) = limit {
        let end = Instant::now() + limit;
        while child.try_wait()?.is_none() {
            if Instant::now() > end {
                // The whole group (ssh, index-pack), TERM first: git then removes its ref
                // locks, in the repository every workspace shares.
                let group = -(child.id() as i32);
                unsafe { libc::kill(group, libc::SIGTERM) };
                let grace = Instant::now() + Duration::from_secs(2);
                while child.try_wait()?.is_none() && Instant::now() < grace {
                    std::thread::sleep(Duration::from_millis(50));
                }
                unsafe { libc::kill(group, libc::SIGKILL) };
                let _ = child.wait();
                bail!("git {} took over {} s", args[0], limit.as_secs());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn base(repo: &Path) -> (String, Vec<String>) {
    let head = |why: &str| ("HEAD".to_string(), vec![format!("! {why}: starting from main's last commit")]);
    if git(repo, &["remote", "get-url", "origin"], None).is_err() {
        return ("HEAD".into(), Vec::new());
    }
    let exists = |branch: &str| git(repo, &["rev-parse", "-q", "--verify", &format!("refs/remotes/origin/{branch}")], None).is_ok();
    let default = git(repo, &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"], None)
        .ok()
        .and_then(|r| r.strip_prefix("origin/").map(str::to_string))
        .or_else(|| ["main", "master"].into_iter().find(|b| exists(b)).map(str::to_string));
    let Some(default) = default else { return head("origin's default branch isn't known (git remote set-head origin --auto)") };
    let mut notes = Vec::new();
    if let Err(e) = git(repo, &["fetch", "-q", "origin", &default], Some(Duration::from_secs(5))) {
        notes.push(format!("! couldn't fetch origin ({e:#}): starting from origin/{default} as last fetched"));
    }
    if !exists(&default) {
        return head(&format!("origin/{default} was never fetched"));
    }
    (format!("origin/{default}"), notes)
}

fn branch_name(repo: &Path, name: &str, prefix: &str) -> String {
    let prefix: String = prefix.chars().filter(|c| c.is_ascii_alphanumeric() || "-_./".contains(*c)).collect();
    let prefix = prefix.trim_matches('/');
    if !prefix.is_empty() {
        return format!("{prefix}/{name}");
    }
    let login = || {
        let url = git(repo, &["remote", "get-url", "origin"], None).ok()?;
        let out = Command::new("gh").args(["config", "get", "-h", &remote_host(&url)?, "user"]).env("PATH", crate::scripts::path()).stdin(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|l| !l.is_empty())
    };
    let user = git(repo, &["config", "user.name"], None)
        .ok()
        .filter(|n| !n.is_empty())
        .or_else(login)
        .or_else(|| git(repo, &["config", "github.user"], None).ok())
        .unwrap_or_default()
        .to_lowercase();
    let user = user.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
    if user.is_empty() { name.to_string() } else { format!("{user}/{name}") }
}

fn remote_host(url: &str) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.split_once('@').map_or(rest, |(_, host)| host);
    let host = rest.split([':', '/']).next()?;
    (!host.is_empty() && url != host).then(|| host.to_string())
}

/// Only ignored files (tracked ones come with the branch), never out of the repository; a
/// folder ignored whole is looked into only when a pattern names it.
fn include(repo: &Path, root: &Path, extra: &[String]) -> Vec<String> {
    let file = [root, repo].map(|d| d.join(".worktreeinclude")).into_iter().find(|f| f.is_file());
    let mut patterns: Vec<String> = file.map(|f| fs::read_to_string(f).unwrap_or_default().lines().map(str::to_string).collect()).unwrap_or_default();
    patterns.extend(extra.iter().cloned());
    patterns.retain(|p| !p.trim().is_empty() && !p.trim_start().starts_with('#'));
    // Defaults first, so a named `!pattern` can take one away.
    patterns.splice(0..0, DEFAULT_INCLUDE.map(String::from));
    let mut builder = GitignoreBuilder::new(repo);
    for p in &patterns {
        let _ = builder.add_line(None, p);
    }
    let Ok(wanted) = builder.build() else { return vec!["! the include patterns don't parse".into()] };
    let listed = git(repo, &["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"], None).unwrap_or_default();
    let (mut copied, mut notes) = (Vec::new(), Vec::new());
    let mut take = |rel: &Path| {
        let (from, to) = (repo.join(rel), root.join(rel));
        if to.symlink_metadata().is_ok() {
            return;
        }
        let made = to.parent().map_or(Ok(()), fs::create_dir_all).map_err(anyhow::Error::from).and_then(|()| clone(&from, &to));
        match made {
            Ok(()) => copied.push(rel.display().to_string()),
            Err(e) => notes.push(format!("! couldn't copy {}: {e:#}", rel.display())),
        }
    };
    let mut pending: Vec<(PathBuf, bool)> =
        listed.split('\0').filter(|e| !e.is_empty()).map(|e| (PathBuf::from(e.trim_end_matches('/')), e.ends_with('/'))).collect();
    while let Some((rel, is_dir)) = pending.pop() {
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            continue;
        }
        if wanted.matched_path_or_any_parents(&rel, is_dir).is_ignore() {
            take(&rel);
        } else if is_dir && patterns.iter().any(|p| p.trim_start_matches(['!', '/']).starts_with(&format!("{}/", rel.display()))) {
            // Its entries, not following links out.
            for entry in fs::read_dir(repo.join(&rel)).into_iter().flatten().flatten() {
                let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
                pending.push((rel.join(entry.file_name()), is_dir));
            }
        }
    }
    if !copied.is_empty() {
        copied.sort();
        notes.insert(0, format!("from main: {}", copied.join(", ")));
    }
    notes
}

/// A workspace's `.git` file points at main's `.git`, missing in a container that mounts its
/// folder: an override mounts it there, read-only (the repository is shared).
fn compose_override(repo: &Path, root: &Path, project: &str) -> Result<Option<String>> {
    let files = compose_files(root);
    if files.is_empty() {
        return Ok(None);
    }
    let mut command = Command::new("docker");
    command.arg("compose").env("PATH", crate::scripts::path());
    for f in &files {
        command.arg("-f").arg(f);
    }
    let out = command
        .args(["--profile", "*", "config", "--format", "json"])
        .current_dir(root)
        .env("COMPOSE_PROJECT_NAME", project)
        .stdin(Stdio::null())
        .output()
        .context("running docker compose config")?;
    if !out.status.success() {
        bail!("docker compose config: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let config: serde_json::Value = serde_json::from_slice(&out.stdout).context("reading docker compose config")?;
    let (root, git_dir) = (root.canonicalize()?, repo.join(".git").canonicalize()?);
    let mount = serde_json::json!({ "volumes": [{ "type": "bind", "source": git_dir, "target": git_dir, "read_only": true }] });
    let services: serde_json::Map<String, serde_json::Value> = config["services"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, service)| {
            service["volumes"].as_array().into_iter().flatten().any(|v| {
                v["type"] == "bind" && v["source"].as_str().and_then(|s| Path::new(s).canonicalize().ok()).is_some_and(|s| root.starts_with(s))
            })
        })
        .map(|(name, _)| (name.clone(), mount.clone()))
        .collect();
    if services.is_empty() {
        return Ok(None);
    }
    let path = override_path(repo, project);
    fs::create_dir_all(path.parent().expect("has a parent"))?;
    // JSON is YAML.
    fs::write(&path, serde_json::to_vec_pretty(&serde_json::json!({ "services": services }))?)?;
    Ok(Some(files.iter().chain([&path]).map(|f| f.to_string_lossy()).collect::<Vec<_>>().join(":")))
}

/// In Pulpo's state, not the workspace's folder (it would show in its changes). Hashed by repo:
/// two repositories of the same name can have workspaces of the same name.
fn override_path(repo: &Path, project: &str) -> PathBuf {
    let hash = fnv(repo.as_os_str().as_bytes());
    paths::state_dir().join("compose").join(format!("{project}-{:08x}.yaml", hash as u32))
}

fn clone(from: &Path, to: &Path) -> Result<()> {
    let (src, dst) = (CString::new(from.as_os_str().as_bytes())?, CString::new(to.as_os_str().as_bytes())?);
    if unsafe { libc::clonefile(src.as_ptr(), dst.as_ptr(), CLONE_NOFOLLOW) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    let copied = Command::new("cp").arg("-RP").arg(from).arg(to).stdin(Stdio::null()).output()?;
    if !copied.status.success() {
        bail!("{error}; cp: {}", String::from_utf8_lossy(&copied.stderr).trim());
    }
    Ok(())
}

pub fn env(wt: &Worktree) -> Vec<(String, String)> {
    let mut env = vec![("COMPOSE_PROJECT_NAME".to_string(), wt.project.clone()), ("PULPO_WORKSPACE_NAME".to_string(), wt.name.clone())];
    env.extend(wt.ports.iter().map(|(var, port)| (var.clone(), port.to_string())));
    let path = |p: &Path| p.to_string_lossy().into_owned();
    if let Some(port) = wt.port {
        env.push(("PULPO_PORT".into(), port.to_string()));
        if compose_file(&wt.root).is_none() {
            env.push(("PORT".into(), port.to_string()));
        }
    }
    env.push(("PULPO_ROOT_PATH".into(), path(&wt.repo)));
    env.push(("PULPO_WORKSPACE_PATH".into(), path(&wt.root)));
    if wt.compose_file.is_some() {
        // Read now: a compose file added since counts, and the override
        // only while it's there (state cleared, Compose would fail).
        let over = override_path(&wt.repo, &wt.project);
        let files: Vec<PathBuf> = compose_files(&wt.root).into_iter().chain(over.is_file().then_some(over)).collect();
        if !files.is_empty() {
            env.push(("COMPOSE_FILE".into(), files.iter().map(|f| path(f)).collect::<Vec<_>>().join(":")));
            env.push(("COMPOSE_PATH_SEPARATOR".into(), ":".into()));
        }
    }
    env
}

pub fn unsaved(wt: &Worktree) -> Vec<String> {
    let run = |args: &[&str]| -> Option<String> {
        let out = Command::new("git").arg("-C").arg(&wt.root).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let mut lost = Vec::new();
    if !wt.root.is_dir() {
        return lost;
    }
    match run(&["status", "--porcelain"]).map(|out| out.lines().count()) {
        Some(0) => {}
        Some(n) => lost.push(format!("{n} uncommitted change(s)")),
        None => lost.push("changes git couldn't check".into()),
    }
    if run(&["symbolic-ref", "-q", "HEAD"]).is_none() {
        match run(&["rev-list", "HEAD", "--not", "--branches", "--remotes"]).map(|out| out.lines().count()) {
            Some(0) => {}
            Some(n) => lost.push(format!("{n} commit(s) on no branch")),
            None => lost.push("commits git couldn't check".into()),
        }
    }
    lost
}

pub fn kept_branch(wt: &Worktree) -> Option<String> {
    let current = git(&wt.root, &["branch", "--show-current"], None).ok().filter(|b| !b.is_empty())?;
    let tip = git(&wt.repo, &["rev-parse", "-q", "--verify", &format!("refs/heads/{current}")], None).ok();
    let untouched = wt.made_branch && wt.branch.as_ref() == Some(&current) && tip.is_some() && tip == wt.start;
    (!untouched).then_some(current)
}

fn in_workspaces_folder(root: &Path) -> bool {
    let parent = root.parent();
    let ours = parent.and_then(Path::parent).is_some_and(|dir| same_path(dir, &paths::workspaces_dir()))
        && parent.and_then(Path::file_name).is_some_and(|repo| repo != "..");
    ours && root.file_name().is_some_and(|name| !name.is_empty() && name != "..")
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn is_our_worktree(repo: &Path, root: &Path) -> bool {
    in_workspaces_folder(root) && !same_path(repo, root) && crate::git::worktrees(repo).iter().any(|w| same_path(w, root))
}

pub fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

pub fn setup_script(wt: &Worktree, config: &Config, notes: &[String]) -> String {
    let root = quote(&wt.root.to_string_lossy());
    let main = &wt.main_project;
    let mut s = String::from("step() { printf '\\n\\033[1m%s\\033[0m\\n' \"$1\"; }\nsetup() (\nset -e\nset -o pipefail\n");
    s += &format!("cd {root}\n");
    let what = format!("Workspace {}: branch {}, a worktree of {}", wt.name, wt.branch.as_deref().unwrap_or_default(), wt.repo.display());
    s += &format!("step {}\n", quote(&what));
    if let Some(port) = wt.port {
        s += &format!("echo {}\n", quote(&format!("  PULPO_PORT={port} (to {})", port + BLOCK - 1)));
    }
    for (var, port) in &wt.ports {
        s += &format!("echo {}\n", quote(&format!("  {var}={port}")));
    }
    s += &format!("echo {}\n", quote(&format!("  settings: {}", config_path(&wt.repo).display())));
    for note in notes {
        s += &format!("echo {}\n", quote(&format!("  {note}")));
    }
    s += "if [ -f .gitmodules ]; then\nstep 'Submodules'\nGIT_TERMINAL_PROMPT=0 git submodule update --init --recursive || echo '  ! some submodules could not be fetched: the rest of the setup goes on'\nfi\n";
    if compose_file(&wt.root).is_some() {
        if !wt.images.is_empty() {
            s += "step \"Reusing main's images\"\n";
            for image in &wt.images {
                let (from, to) = (quote(&format!("{main}-{image}")), quote(&format!("{}-{image}", wt.project)));
                s += &format!("if docker image inspect {from} >/dev/null 2>&1; then docker tag {from} {to}; echo \"  {image}\"; fi\n");
            }
        }
        s += &copy_db(wt, config);
        let fresh = !config.db.is_empty() && !config.db_service.is_empty() && !config.fresh.is_empty();
        // Built still: main's images can be older than the workspace's code.
        s += "step 'Starting its containers'\ndocker compose up -d --build\n";
        if fresh {
            s += &format!("if [ -n \"$fresh\" ]; then step 'Preparing the fresh database'; {}; fi\n", config.fresh);
        }
    }
    if !config.setup.is_empty() {
        s += &format!("step 'Setup'\n{}\n", config.setup);
    }
    if compose_file(&wt.root).is_some() {
        // Crashed, or crashing in a loop under a restart policy.
        s += "ids=$(docker compose ps -aq)\n";
        s += "stopped=$([ -z \"$ids\" ] || docker inspect --format '{{index .Config.Labels \"com.docker.compose.service\"}} {{.State.Status}} {{.State.ExitCode}} {{.RestartCount}}' $ids \\\n  | awk '($2 == \"exited\" && $3 != 0) || $2 == \"restarting\" || $4 > 0 { print $1 }' | sort -u)\n";
        s += "for service in $stopped; do step \"$service stopped\"; docker compose logs --no-log-prefix --tail 20 \"$service\"; done\n";
        s += "[ -z \"$stopped\" ]\n";
    }
    // Called on its own: in an `if`, the shell would ignore its `set -e`.
    s += ")\nsetup\nstatus=$?\nif [ $status = 0 ]; then\n";
    s += &format!("printf '\\n\\033[1;32m%s\\033[0m\\n' {}\n", quote(&format!("✓ Workspace {} is ready", wt.name)));
    for (var, port) in &wt.ports {
        s += &format!("echo {}\n", quote(&format!("  {var}: localhost:{port}")));
    }
    s += "else\n";
    s += &format!("printf '\\n\\033[1;31m%s\\033[0m\\n' {}\n", quote(&format!("✗ The setup of workspace {} failed", wt.name)));
    // Hides the cursor: the tab is done.
    s += "fi\nprintf '\\033[?25l'\nexit $status\n";
    s
}

fn copy_db(wt: &Worktree, config: &Config) -> String {
    let mut s = String::new();
    if config.db.is_empty() || config.db_service.is_empty() {
        return s;
    }
    let db = quote(&config.db_service);
    let copy = match config.db.as_str() {
        "mysql" => Some((
            "MYSQL_PWD=\"$MYSQL_ROOT_PASSWORD\" exec mysqldump -uroot --all-databases --single-transaction --routines --events --triggers --quick",
            "MYSQL_PWD=\"$MYSQL_ROOT_PASSWORD\" exec mysql -uroot",
        )),
        "postgres" => Some(("exec pg_dumpall -U \"${POSTGRES_USER:-postgres}\"", "exec psql -q -U \"${POSTGRES_USER:-postgres}\" -d postgres")),
        _ => None,
    };
    let main = quote(&wt.main_project);
    s += COPY_VOLUMES;
    s += &format!("from=$(docker compose -p {main} ps -aq {db} 2>/dev/null)\n");
    s += "if [ -n \"$from\" ] && [ -n \"$(docker inspect -f \"$volumes\" \"$from\")\" ]; then\n";
    s += "step \"Copying main's database\"\n";
    s += &format!("docker compose create {db}\ncopy_volumes \"$from\" \"$(docker compose ps -aq {db})\" {}\n", quote(&wt.project));
    if let Some((dump, restore)) = copy {
        s += &format!("elif [ -n \"$(docker compose -p {main} ps -q --status running {db} 2>/dev/null)\" ]; then\n");
        s += &format!("step \"Copying main's database\"\ndocker compose up -d --wait {db}\n");
        s += &format!("docker compose -p {main} exec -T {db} sh -c {} | docker compose exec -T {db} sh -c {}\n", quote(dump), quote(restore));
    }
    s += "else\nstep \"main has no database to copy: starting from a fresh one\"\nfresh=1\nfi\n";
    s
}

fn word(text: &str) -> String {
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')) { text.to_string() } else { quote(text) }
}

/// Run in the workspace's folder with its environment, like the setup.
pub fn reset_db_script(wt: &Worktree, config: &Config) -> Option<String> {
    if config.db.is_empty() || config.db_service.is_empty() {
        return None;
    }
    let (project, db) = (word(&wt.project), word(&config.db_service));
    let mut s = String::from("step() { printf '\\n\\033[1m%s\\033[0m\\n' \"$1\"; }\nreset() (\nset -e\nset -o pipefail\n");
    s += &format!("cd {}\n", quote(&wt.root.to_string_lossy()));
    s += "step 'Resetting the database'\n";
    s += &format!("cid=$(docker compose -p {project} ps -aq {db} 2>/dev/null)\n");
    s += "if [ -n \"$cid\" ]; then\nimage=$(docker inspect -f '{{.Image}}' \"$cid\")\n";
    s += "named=$(docker inspect -f '{{range .Mounts}}{{if eq .Type \"volume\"}}{{.Name}}{{\"\\n\"}}{{end}}{{end}}' \"$cid\")\nfi\n";
    // A volume the compose file names or marks external is main's too: not ours to empty.
    s += "for v in $named; do\nprintf '%s' \"$v\" | grep -Eq '^[0-9a-f]{64}$' && continue\n";
    s += &format!(
        "[ \"$(docker volume inspect -f '{{{{index .Labels \"com.docker.compose.project\"}}}}' \"$v\")\" = {} ] || {{ echo \"  ✗ the volume $v is shared with another project: nothing was reset\"; exit 1; }}\ndone\n",
        quote(&wt.project)
    );
    s += &format!("docker compose -p {project} rm -s -f -v {db}\n");
    // Anonymous volumes went with the container: only the named ones are left.
    s += "for v in $named; do\ndocker volume inspect \"$v\" >/dev/null 2>&1 || continue\n";
    s += "docker run --rm --user 0 --entrypoint sh -v \"$v:/v\" \"$image\" -c 'rm -rf /v/* /v/.[!.]*'\ndone\n";
    s += &copy_db(wt, config);
    s += &format!("docker compose -p {project} up -d {db}\n");
    if !config.fresh.is_empty() {
        s += &format!("if [ -n \"$fresh\" ]; then step 'Preparing the fresh database'; {}; fi\n", config.fresh);
    }
    s += ")\nreset\nstatus=$?\nif [ $status = 0 ]; then\n";
    s += &format!("printf '\\n\\033[1;32m%s\\033[0m\\n' {}\n", quote("✓ database reset"));
    s += "else\n";
    s += &format!("printf '\\n\\033[1;31m%s\\033[0m\\n' {}\n", quote("✗ database reset failed"));
    s += "fi\nexit $status\n";
    Some(s)
}

/// Copies container $1's volumes into $2's, with reflinks where the disk has them. A running $1
/// is paused meanwhile: its files are then as after a crash, which a database recovers from.
/// Only into volumes of project $3: one the compose file names or marks external is main's too.
const COPY_VOLUMES: &str = r#"volumes='{{range .Mounts}}{{if eq .Type "volume"}}{{.Name}} {{.Destination}}{{"\n"}}{{end}}{{end}}'
copy_volumes() (
image=$(docker inspect -f '{{.Image}}' "$1")
sources=$(docker inspect -f "$volumes" "$1" | awk '{ print $1 }')
targets=$(docker inspect -f "$volumes" "$2")
for target in $(printf '%s\n' "$targets" | awk '{ print $1 }'); do
if printf '%s\n' "$sources" | grep -qxF "$target" || { ! printf '%s' "$target" | grep -Eq '^[0-9a-f]{64}$' \
  && [ "$(docker volume inspect -f '{{index .Labels "com.docker.compose.project"}}' "$target")" != "$3" ]; }; then
echo "  ✗ the volume $target is shared with main: nothing was copied"
exit 1
fi
done
if [ "$(docker inspect -f '{{.State.Running}}' "$1")" = true ]; then
trap 'docker unpause "$1" >/dev/null' EXIT
trap 'exit 1' INT TERM HUP
docker pause "$1" >/dev/null
fi
docker inspect -f "$volumes" "$1" | while read -r name dest; do
[ -n "$name" ] || continue
target=$(printf '%s\n' "$targets" | awk -v d="$dest" '$2 == d { print $1 }')
[ -n "$target" ] || { echo "  ! the workspace's database has no volume at $dest"; exit 1; }
docker run --rm --user 0 --entrypoint sh -v "$name:/from" -v "$target:/to" "$image" \
  -c 'rm -rf /to/* /to/.[!.]* && { cp -a --reflink=auto /from/. /to/ 2>/dev/null || cp -a /from/. /to/; }'
echo "  $dest"
done
)
"#;

pub fn removal_script(wt: &Worktree, exe: &Path) -> String {
    let checkout = if wt.root.is_dir() { &wt.root } else { &wt.repo };
    let settings = config(&wt.repo, checkout).map(|(c, _)| c).unwrap_or_default();
    teardown_script(wt, &settings, exe)
}

pub fn teardown_script(wt: &Worktree, config: &Config, exe: &Path) -> String {
    let repo_gone = !wt.repo.is_dir();
    // Only ever what Pulpo made: one of the repository's worktrees in `~/.pulpo-desktop/workspaces/<repo>`,
    // its folder deleted by hand (the worktree's record left in main's `.git`), or its repository gone.
    let ours = || wt.root.canonicalize().is_ok_and(|root| in_workspaces_folder(&root));
    let safe = is_our_worktree(&wt.repo, &wt.root) || (in_workspaces_folder(&wt.root) && (!wt.root.exists() || (repo_gone && ours())));
    if !safe {
        return format!("echo {}\nexit 1\n", quote(&format!("Not removing {}: not a workspace's folder", wt.root.display())));
    }
    let root = quote(&wt.root.to_string_lossy());
    let mut s = String::from("remove() (\nset -e\n");
    if !config.teardown.is_empty() {
        s += &format!("if [ -d {root} ]; then\ncd {root}\n{}\nfi\n", config.teardown);
    }
    s += "cd /\n";
    let compose = compose_file(&wt.repo).is_some() || compose_file(&wt.root).is_some() || !wt.images.is_empty();
    if compose || repo_gone {
        let mut down = format!("env -u COMPOSE_FILE docker compose -p {} down -v --remove-orphans\n", quote(&wt.project));
        for image in &wt.images {
            down += &format!("docker image rm {} >/dev/null 2>&1 || true\n", quote(&format!("{}-{image}", wt.project)));
        }
        // Its compose file may have gone with the repository, not its containers: tried all the same.
        s += &if compose { down } else { format!("{{\n{down}}} || echo '  ! Compose could not remove its containers, if it had any'\n") };
    }
    let repo = quote(&wt.repo.to_string_lossy());
    if repo_gone {
        s += &format!("rm -rf {root}\n");
    } else {
        // Forced twice: it's locked, and its changes go with it (asked before).
        s += &format!(
            "if [ -d {root} ]; then git -C {repo} worktree remove --force --force {root}; \
             else git -C {repo} worktree unlock {root} 2>/dev/null || true; git -C {repo} worktree prune; fi\n"
        );
        if let (true, Some(branch), Some(start)) = (wt.made_branch, &wt.branch, &wt.start) {
            let tip = format!("$(git -C {repo} rev-parse -q --verify {})", quote(&format!("refs/heads/{branch}")));
            s += &format!("if [ \"{tip}\" = {start} ]; then git -C {repo} branch -q -D {} || true; fi\n", quote(branch));
        }
    }
    if wt.compose_file.is_some() {
        s += &format!("rm -f {}\n", quote(&override_path(&wt.repo, &wt.project).to_string_lossy()));
    }
    s += &format!("{} forget-workspace {root}\n)\n", quote(&exe.to_string_lossy()));
    s += &format!(
        "remove\nif [ $? = 0 ]; then echo {}; else echo 'Stopped before deleting anything that was left (see above).'; exit 1; fi\n",
        quote(&format!("Workspace {} removed.", wt.name))
    );
    s
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const RAILS_APP: &str = r#"services:
  db:
    image: mysql:8.0
    ports:
      - ${DB_PORT:-3306}:3306
    volumes:
      - ./db/initdb.d:/docker-entrypoint-initdb.d:Z
  redis:
    image: redis:7.4
    ports:
      - ${REDIS_PORT:-6379}:6379
  app:
    build:
      context: .
      target: development
    ports:
      - ${APP_PORT:-8080}:8080
  sidekiq:
    build:
      context: .
  sidekiq-web:
    build:
      context: .
    ports:
      - ${SIDEKIQ_WEB_PORT:-8081}:8081
"#;

    #[test]
    fn guesses_a_rails_app() {
        let g = guess(RAILS_APP);
        assert_eq!(g.ports, ["DB_PORT", "REDIS_PORT", "APP_PORT", "SIDEKIQ_WEB_PORT"]);
        assert_eq!(g.images, ["app", "sidekiq", "sidekiq-web"]);
        assert_eq!(g.db, Some(("db".into(), "mysql".into())));
        assert!(g.warnings.is_empty(), "{:?}", g.warnings);
    }

    #[test]
    fn warns_about_what_workspaces_share() {
        let g = guess(
            "version: '3'\nservices:\n  builder:\n    container_name: web-builder\n    image: ghcr.io/x\n    ports:\n      - '3000:3000'\nvolumes:\n  data:\n    name: shared-data\n",
        );
        assert!(g.ports.is_empty());
        assert_eq!(g.warnings.len(), 3, "{:?}", g.warnings);
        assert!(g.warnings[0].contains("container name"));
        assert!(g.warnings[1].contains("fixed port 3000"));
        assert!(g.warnings[2].contains("shared-data"));
    }

    #[test]
    fn allocates_free_blocks() {
        let taken: BTreeSet<u16> = [30000, 30001].into();
        assert_eq!(allocate(&taken, 4, |_| true).unwrap(), [30010, 30011, 30012, 30013]);
        assert_eq!(allocate(&BTreeSet::new(), 2, |p| p != 30001).unwrap(), [30010, 30011]);
        assert_eq!(allocate(&BTreeSet::new(), 0, |_| true).unwrap(), Vec::<u16>::new());
    }

    #[test]
    fn ports_start_at_thirty_thousand() {
        assert_eq!(allocate(&BTreeSet::new(), 10, |_| true), Some((30000..30010).collect::<Vec<u16>>()));
    }

    #[test]
    fn names_compose_projects_like_compose() {
        assert_eq!(project_name("My.App"), "myapp");
        assert_eq!(project_name("shop-fix_1"), "shop-fix_1");
    }

    #[test]
    fn slugs_names_for_folders_branches_and_compose() {
        assert_eq!(slug("Fix Café/Login"), "fix-caf-login");
        assert_eq!(slug("  --Hello__World--  "), "hello__world");
        assert_eq!(slug("ü"), "");
    }

    #[test]
    fn scripts_use_the_workspace() {
        let t = Scratch::new("scripts");
        let root = paths::workspaces_dir().join("shop/a");
        fs::create_dir_all(t.join("shop")).unwrap();
        let wt = Worktree {
            name: "a".into(),
            repo: t.join("shop"),
            root: root.clone(),
            project: "shop-a".into(),
            main_project: "shop".into(),
            ports: vec![("APP_PORT".into(), 30002)],
            images: vec!["app".into()],
            ..Worktree::default()
        };
        let config = Config { db: "mysql".into(), db_service: "db".into(), ..Config::default() };
        let teardown = teardown_script(&wt, &config, Path::new("/bin/pulpo"));
        assert!(teardown.contains("docker compose -p 'shop-a' down -v --remove-orphans\n"));
        assert!(teardown.contains(&format!("worktree remove --force --force '{}'", root.display())));
        assert!(teardown.contains(&format!("'/bin/pulpo' forget-workspace '{}'", root.display())));
        assert_eq!(env(&wt)[0], ("COMPOSE_PROJECT_NAME".into(), "shop-a".into()));
        assert_eq!(quote("it's"), r"'it'\''s'");
        let elsewhere = Worktree { root: "/code/shop".into(), ..wt };
        assert!(!teardown_script(&elsewhere, &config, Path::new("/bin/pulpo")).contains("worktree remove"));
    }

    #[test]
    fn removes_a_workspace_whose_repository_is_gone_only_from_the_workspaces_folder() {
        let t = Scratch::new("repo-gone");
        let root = paths::workspaces_dir().join("shop/a");
        fs::create_dir_all(&root).unwrap();
        let wt = Worktree { name: "a".into(), repo: t.join("gone"), root: root.clone(), project: "shop-a".into(), made_branch: true, branch: Some("a".into()), start: Some("abc".into()), ..Worktree::default() };
        let script = teardown_script(&wt, &Config::default(), Path::new("/usr/bin/true"));
        assert!(script.contains(&format!("rm -rf '{}'\n", root.display())), "{script}");
        assert!(script.contains("docker compose -p 'shop-a' down -v") && !script.contains("git -C"), "{script}");
        let out = Command::new("sh").args(["-c", &script]).env("PATH", "/usr/bin:/bin").current_dir("/").output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        assert!(!root.exists() && root.parent().unwrap().is_dir());
        let elsewhere = t.join("elsewhere/a");
        fs::create_dir_all(&elsewhere).unwrap();
        let script = teardown_script(&Worktree { root: elsewhere.clone(), ..wt }, &Config::default(), Path::new("/usr/bin/true"));
        assert!(!script.contains("rm -rf") && script.contains("Not removing"), "{script}");
    }

    #[test]
    fn reset_script_copies_the_database_like_setup() {
        let _t = Scratch::new("reset");
        let wt = Worktree {
            name: "a".into(),
            repo: "/code/shop".into(),
            root: paths::workspaces_dir().join("shop/a"),
            project: "shop-a".into(),
            main_project: "shop".into(),
            ..Worktree::default()
        };
        let config = Config { db: "postgres".into(), db_service: "db".into(), ..Config::default() };
        let script = reset_db_script(&wt, &config).unwrap();
        assert!(script.contains("rm -s -f -v db"));
        assert!(script.contains(&copy_db(&wt, &config)));
        assert!(script.contains("up -d db"));
        assert!(script.contains(r#"docker volume inspect -f '{{index .Labels "com.docker.compose.project"}}'"#));
        assert!(script.find("com.docker.compose.project").unwrap() < script.find("rm -s -f -v db").unwrap());
        assert!(script.contains("✓ database reset") && script.contains("✗ database reset failed"));
        assert!(!script.contains("fresh database"));
        let fresh = reset_db_script(&wt, &Config { fresh: "make seed".into(), ..config.clone() }).unwrap();
        let step = fresh.find("if [ -n \"$fresh\" ]; then step 'Preparing the fresh database'; make seed; fi\n").expect("the fresh step");
        assert!(fresh.find("up -d db").unwrap() < step && step < fresh.find("✓ database reset").unwrap());
        assert!(reset_db_script(&wt, &Config { db: String::new(), ..config }).is_none());
    }

    #[test]
    fn removal_stops_when_a_step_fails() {
        let t = Scratch::new("teardown");
        let repo = t.join("r");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let (wt, _) = create(reserve(&repo, "a", &Config::default(), &BTreeSet::new()).unwrap(), Some("a"), &Config::default()).unwrap();
        let run = |teardown: &str| {
            let config = Config { teardown: teardown.into(), ..Config::default() };
            let script = teardown_script(&wt, &config, Path::new("/usr/bin/true"));
            Command::new("sh").args(["-c", &script]).output().unwrap();
        };
        run("false");
        assert!(wt.root.is_dir());
        run("true");
        assert!(!wt.root.exists());
    }

    /// Needs Docker: `make docker`.
    #[test]
    #[ignore]
    fn sets_up_any_compose_project_on_its_own() {
        let t = Scratch::new("docker");
        let repo = t.join("shop");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        let compose = |extra: &str| format!(r#"services:
  db:
    image: postgres:16-alpine
    environment:
      POSTGRES_PASSWORD: pw
    healthcheck:
      test: pg_isready -U postgres
      interval: 1s
      retries: 30
    ports:
      - ${{PG_PORT:-15432}}:5432
  web:
    build: .
    ports:
      - "${{WEB_PORT:-18080}}:8000"
    volumes:
      - .:/srv
    depends_on:
      db:
        condition: service_healthy
  init:
    image: alpine:3.20
    command: "true"
{extra}"#);
        fs::write(repo.join("compose.yaml"), compose("")).unwrap();
        fs::write(repo.join("Dockerfile"), "FROM alpine:3.20\nCOPY version /version\nCMD [\"sleep\", \"1d\"]\n").unwrap();
        fs::write(repo.join("version"), "old").unwrap();
        run_git(&repo, &["add", "."]);
        run_git(&repo, &["commit", "-q", "-m", "1"]);
        let sh = |dir: &Path, script: &str, env: Vec<(String, String)>| {
            // Not this terminal's project, when it runs in a workspace.
            let mut command = Command::new("sh");
            command.args(["-c", script]).current_dir(dir).env_remove("COMPOSE_PROJECT_NAME").env_remove("COMPOSE_FILE");
            let out = command.envs(env).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
            (out.status.success(), text)
        };
        // Left by a run that failed: its project names are fixed.
        for project in ["shop", "shop-a", "shop-b"] {
            sh(&repo, &format!("docker compose -p {project} down -v --remove-orphans"), vec![]);
        }
        let (ok, out) = sh(&repo, "docker compose up -d --build --wait db web && docker compose exec -T db psql -U postgres -c 'create table kept (x int)' -c 'insert into kept values (7)'", vec![]);
        assert!(ok, "{out}");
        fs::write(repo.join("version"), "new").unwrap();
        run_git(&repo, &["commit", "-qam", "2"]);

        let taken = std::cell::RefCell::new(BTreeSet::new());
        let run = |name: &str| {
            let (config, warnings) = config(&repo, &repo).unwrap();
            let (wt, notes) = create(reserve(&repo, name, &config, &taken.borrow()).unwrap(), None, &config).unwrap();
            taken.borrow_mut().extend(wt.ports.iter().map(|(_, p)| *p).chain(wt.port.into_iter().flat_map(|p| p..p + BLOCK)));
            let script = setup_script(&wt, &config, &notes);
            let (ok, out) = sh(&wt.root, &script, env(&wt));
            assert!(warnings.is_empty(), "{warnings:?}");
            (wt, config, ok, out)
        };
        let (a, ca, ok, out) = run("a");
        assert!(ok, "{out}");
        assert!(out.contains("  /var/lib/postgresql/data\n") && out.contains("✓ Workspace a is ready"), "{out}");
        let (_, v) = sh(&a.root, "docker compose exec -T web cat /version", env(&a));
        assert_eq!(v.trim(), "new");
        let (_, tables) = sh(&a.root, "docker compose exec -T db psql -U postgres -tc '\\dt'", env(&a));
        assert!(tables.contains("kept"), "{tables}");

        let (ok, out) = sh(&a.root, "docker compose exec -T db psql -U postgres -c 'insert into kept values (99)'", env(&a));
        assert!(ok, "{out}");
        let (ok, out) = sh(&a.root, &reset_db_script(&a, &ca).unwrap(), env(&a));
        assert!(ok && out.contains("✓ database reset"), "{out}");
        let mut rows = String::new();
        for _ in 0..30 {
            let (ok, out) = sh(&a.root, "docker compose exec -T db psql -U postgres -tc 'select x from kept'", env(&a));
            rows = out;
            if ok {
                break;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        assert!(rows.contains('7') && !rows.contains("99"), "{rows}");

        fs::write(repo.join("compose.yaml"), compose("  worker:\n    image: alpine:3.20\n    command: sh -c 'echo boom; exit 3'\n    restart: on-failure\n")).unwrap();
        run_git(&repo, &["commit", "-qam", "3"]);
        // Main's database stopped: copied all the same.
        sh(&repo, "docker compose stop db", vec![]);
        let (b, cb, ok, out) = run("b");
        assert!(!ok, "{out}");
        assert!(out.contains("worker stopped") && out.contains("boom") && out.contains("✗ The setup of workspace b failed"), "{out}");
        let (_, tables) = sh(&b.root, "docker compose exec -T db psql -U postgres -tc '\\dt'", env(&b));
        assert!(tables.contains("kept"), "{tables}");

        for (wt, c) in [(a, ca), (b, cb)] {
            let (ok, out) = sh(&repo, &teardown_script(&wt, &c, Path::new("/usr/bin/true")), vec![]);
            assert!(ok, "{out}");
        }
        sh(&repo, "docker compose down -v", vec![]);
    }

    #[test]
    fn never_empties_a_volume_the_workspace_shares() {
        let _t = Scratch::new("shared-guard");
        let wt = Worktree { name: "a".into(), repo: "/code/shop".into(), project: "shop-a".into(), main_project: "shop".into(), ..Worktree::default() };
        let config = Config { db: "postgres".into(), db_service: "db".into(), ..Config::default() };
        assert!(copy_db(&wt, &config).contains("copy_volumes \"$from\" \"$(docker compose ps -aq 'db')\" 'shop-a'\n"));
        let guard = COPY_VOLUMES.find(r#"{{index .Labels "com.docker.compose.project"}}"#).expect("the guard");
        assert!(COPY_VOLUMES.contains("is shared with main: nothing was copied"));
        assert!(guard < COPY_VOLUMES.find("docker pause").unwrap() && guard < COPY_VOLUMES.find("rm -rf /to/*").unwrap());
    }

    /// Needs Docker: `make docker`.
    #[test]
    #[ignore]
    fn sets_up_any_compose_project_but_never_empties_a_shared_volume() {
        let tag = format!("pa-shared-{}", std::process::id());
        let sh = |script: &str| {
            let out = Command::new("sh").args(["-c", script]).output().unwrap();
            (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
        };
        let clean = format!("docker rm -f {tag}-from {tag}-to >/dev/null 2>&1; docker volume rm {tag} {tag}-main {tag}-mine >/dev/null 2>&1");
        sh(&clean);
        let made = sh(&format!(
            "set -e\ndocker volume create {tag}\ndocker volume create --label com.docker.compose.project={tag}-shop {tag}-main\n\
             docker volume create --label com.docker.compose.project={tag}-shop-a {tag}-mine\n\
             docker run --rm -v {tag}:/data alpine:3.20 sh -c 'echo kept > /data/f; cp /data/f /data/g'\n\
             docker run --rm -v {tag}-main:/data alpine:3.20 sh -c 'echo main > /data/f'\n\
             docker create --name {tag}-from -v {tag}:/data alpine:3.20"
        ));
        assert!(made.0, "{}", made.1);
        let copy_into = |volume: &str| {
            sh(&format!("docker rm -f {tag}-to >/dev/null 2>&1; docker create --name {tag}-to -v {volume}:/data alpine:3.20 >/dev/null"));
            sh(&format!("{COPY_VOLUMES}copy_volumes {tag}-from {tag}-to {tag}-shop-a"))
        };
        let read = |volume: &str| sh(&format!("docker run --rm -v {volume}:/data alpine:3.20 cat /data/f")).1.trim().to_string();
        for (volume, kept) in [(tag.clone(), "kept"), (format!("{tag}-main"), "main")] {
            let (ok, out) = copy_into(&volume);
            assert!(!ok && out.contains(&format!("✗ the volume {volume} is shared with main: nothing was copied")), "{out}");
            assert_eq!(read(&volume), kept);
        }
        let (ok, out) = copy_into(&format!("{tag}-mine"));
        assert!(ok && out.contains("/data"), "{out}");
        assert_eq!(read(&format!("{tag}-mine")), "kept");
        sh(&clean);
    }

    pub(crate) fn run_git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(dir)
            .args(["-c", "user.email=t@t", "-c", "user.name=Test User", "-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    pub(crate) struct Scratch(PathBuf);

    impl Scratch {
        pub(crate) fn new(name: &str) -> Scratch {
            let t = crate::scratch(name);
            paths::use_test_root(&t);
            Scratch(t)
        }
    }

    impl std::ops::Deref for Scratch {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl AsRef<Path> for Scratch {
        fn as_ref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn layers_settings() {
        let t = Scratch::new("layers");
        let repo = t.join("layered");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        fs::write(repo.join("Gemfile.lock"), "").unwrap();
        fs::write(repo.join("package-lock.json"), "").unwrap();
        let (c, _) = config(&repo, &repo).unwrap();
        assert_eq!(c.setup, "bundle install && npm ci");
        let written = fs::read_to_string(config_path(&repo)).unwrap();
        assert!(written.contains("# setup = \"bundle install && npm ci\""));
        assert_eq!(toml::from_str::<Layer>(&written).unwrap(), Layer::default());

        for header in [
            "# with its own Docker project. Guessed from its compose file; edit freely.",
            "# own branch, with its own ports and Docker project. Guessed from its\n# compose file; edit freely.",
        ] {
            fs::write(config_path(&repo), format!("{header}\nports = []\nsetup = \"\"\nteardown = \"\"\n")).unwrap();
            assert_eq!(config(&repo, &repo).unwrap().0.setup, "bundle install && npm ci");
        }

        fs::write(config_path(&repo), "teardown = \"make down\"\nsetup = \"\"\nbranch_prefix = \"team\"\n").unwrap();
        let (c, _) = config(&repo, &repo).unwrap();
        assert_eq!((c.setup.as_str(), c.teardown.as_str()), ("", "make down"));
        assert_eq!(branch_name(&repo, "fix", &c.branch_prefix), "team/fix");
    }

    #[test]
    fn reads_pulpos_settings_until_the_app_has_its_own() {
        let s = Scratch::new("fallback");
        let repo = s.join("shop");
        fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        fs::create_dir_all(paths::pulpo_config_dir().join("repos")).unwrap();
        fs::write(paths::pulpo_config_dir().join("repos/shop.toml"), "setup = \"make seed\"\n").unwrap();
        assert_eq!(config(&repo, &repo).unwrap().0.setup, "make seed");
        assert!(!config_path(&repo).exists());
        fs::create_dir_all(paths::config_dir().join("repos")).unwrap();
        fs::write(config_path(&repo), "setup = \"make other\"\n").unwrap();
        assert_eq!(config(&repo, &repo).unwrap().0.setup, "make other");
    }

    #[test]
    fn stops_a_fetch_that_hangs_with_what_it_started() {
        let t = Scratch::new("hang");
        run_git(&t, &["init", "-q"]);
        let hang = t.join("hang.sh");
        fs::write(&hang, format!("#!/bin/sh\necho $$ > {}\nexec sleep 30\n", t.join("pid").display())).unwrap();
        Command::new("chmod").arg("+x").arg(&hang).status().unwrap();
        let url = format!("ext::{}", hang.display());
        let started = Instant::now();
        let fetched = git(&t, &["-c", "protocol.ext.allow=always", "fetch", &url], Some(Duration::from_secs(1)));
        assert!(fetched.is_err_and(|e| e.to_string().contains("took over")));
        assert!(started.elapsed() < Duration::from_secs(5));
        let pid: i32 = fs::read_to_string(t.join("pid")).unwrap().trim().parse().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(unsafe { libc::kill(pid, 0) } != 0, "the remote's process outlived the fetch");
    }

    #[test]
    fn names_branches_and_overrides() {
        assert_eq!(remote_host("git@github.com:acme/shop.git").as_deref(), Some("github.com"));
        assert_eq!(remote_host("https://github.com/boardchow/pulpo.git").as_deref(), Some("github.com"));
        assert_eq!(remote_host("ssh://git@git.example.com:22/o/r").as_deref(), Some("git.example.com"));
        assert_eq!(remote_host("/tmp/origin.git"), None);
        assert_eq!(remote_host("origin.git"), None);
        assert_eq!(branch_name(Path::new("/nowhere"), "fix", "Valentin/"), "Valentin/fix");
        assert_ne!(override_path(Path::new("/a/app"), "app-x"), override_path(Path::new("/b/app"), "app-x"));
    }

    #[test]
    fn makes_a_worktree_from_the_remote_and_removes_it() {
        let t = Scratch::new("worktree");
        fs::create_dir_all(t.join("upstream")).unwrap();
        let up = t.join("upstream");
        run_git(&up, &["init", "-q"]);
        fs::write(up.join(".gitignore"), ".env*\nnode_modules/\nsecret.key\n").unwrap();
        fs::write(up.join("a.txt"), "committed").unwrap();
        run_git(&up, &["add", "."]);
        run_git(&up, &["commit", "-q", "-m", "a"]);
        run_git(&t, &["clone", "-q", "--bare", "upstream", "origin.git"]);
        run_git(&t, &["clone", "-q", "origin.git", "app"]);
        let main = t.join("app");
        run_git(&main, &["config", "user.name", "Test User"]);
        fs::write(up.join("b.txt"), "pushed").unwrap();
        run_git(&up, &["add", "."]);
        run_git(&up, &["commit", "-q", "-m", "b"]);
        run_git(&up, &["push", "-q", "../origin.git", "main"]);
        fs::write(main.join("a.txt"), "edited").unwrap();
        for f in [".env", ".env.example", "secret.key", "node_modules/x.js"] {
            fs::create_dir_all(main.join(f).parent().unwrap()).unwrap();
            fs::write(main.join(f), f).unwrap();
        }

        let mut taken = BTreeSet::new();
        let mut make = |name: &str, branch: Option<&str>, config: &Config| {
            let made = reserve(&main, name, config, &taken).and_then(|wt| create(wt, branch, config));
            if let Ok((wt, _)) = &made {
                taken.extend(wt.ports.iter().map(|(_, p)| *p).chain(wt.port.into_iter().flat_map(|p| p..p + BLOCK)));
            }
            made
        };
        let config = Config { ports: vec!["APP_PORT".into()], include: vec![".env".into(), "secret.key".into()], ..Config::default() };
        let (s, notes) = make("fix", None, &config).unwrap();
        let root = t.join("workspaces/app/fix");
        assert_eq!(s.root, root);
        assert_eq!((s.branch.as_deref(), s.made_branch), (Some("test-user/fix"), true));
        assert_eq!(run_git(&root, &["branch", "--show-current"]), "test-user/fix");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "committed");
        assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "pushed");
        assert!(root.join(".env").is_file() && root.join("secret.key").is_file(), "{notes:?}");
        assert!(!root.join(".env.example").exists() && !root.join("node_modules").exists());
        assert_eq!(fs::read_to_string(main.join("a.txt")).unwrap(), "edited");
        assert!(run_git(&main, &["worktree", "list", "--porcelain"]).contains("locked"));
        let port = s.port.unwrap();
        assert!(s.ports[0].1 >= port + BLOCK);
        let other = make("other", None, &Config::default()).unwrap().0;
        let p = other.port.unwrap();
        assert!((p..p + BLOCK).all(|q| !(port..port + BLOCK).contains(&q) && q != s.ports[0].1));
        assert!(env(&s).contains(&("PULPO_PORT".into(), port.to_string())) && env(&s).contains(&("PORT".into(), port.to_string())));
        assert!(make("fix", None, &config).is_err());
        assert!(make("bad", Some("no..dots"), &Config::default()).is_err());
        let ticket = make("ticket", Some("team/FND-12-login"), &Config::default()).unwrap().0;
        assert_eq!(run_git(&ticket.root, &["branch", "--show-current"]), "team/FND-12-login");

        assert!(unsaved(&other).is_empty() && kept_branch(&other).is_none());
        fs::write(root.join("c.txt"), "work").unwrap();
        assert_eq!(unsaved(&s), ["1 uncommitted change(s)"]);
        run_git(&root, &["add", "c.txt"]);
        run_git(&root, &["commit", "-q", "-m", "c"]);
        assert_eq!(kept_branch(&s).as_deref(), Some("test-user/fix"));
        for wt in [&s, &other, &ticket] {
            let script = teardown_script(wt, &Config::default(), Path::new("/usr/bin/true"));
            let out = Command::new("sh").args(["-c", &script]).current_dir(&main).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
            assert!(!wt.root.exists());
        }
        let branches = run_git(&main, &["branch", "--list"]);
        assert!(branches.contains("test-user/fix") && !branches.contains("test-user/other"), "{branches}");
        assert!(!run_git(&main, &["worktree", "list"]).contains("workspaces"));
        let gone = make("gone", None, &Config::default()).unwrap().0;
        fs::remove_dir_all(&gone.root).unwrap();
        let script = teardown_script(&gone, &Config::default(), Path::new("/usr/bin/true"));
        let out = Command::new("sh").args(["-c", &script]).current_dir(&main).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        assert!(!run_git(&main, &["worktree", "list"]).contains("gone"));
        assert!(!run_git(&main, &["branch", "--list"]).contains("test-user/gone"));
        assert!(make("gone", None, &Config::default()).is_ok());
        let main_as_workspace = Worktree { root: main.clone(), ..s.clone() };
        assert!(!teardown_script(&main_as_workspace, &Config::default(), Path::new("/usr/bin/true")).contains("worktree remove"));
    }

    #[test]
    fn mounts_main_git_where_a_service_mounts_the_workspace() {
        if !Command::new("docker").args(["compose", "version"]).output().is_ok_and(|o| o.status.success()) {
            eprintln!("skipped: no docker compose");
            return;
        }
        let t = Scratch::new("override");
        fs::create_dir_all(t.join("app/.git")).unwrap();
        fs::create_dir_all(t.join("workspaces/app/x")).unwrap();
        let compose = "services:\n  web:\n    image: alpine\n    volumes:\n      - .:/app\n  tool:\n    extends: web\n    profiles: [tool]\n  db:\n    image: alpine\n    volumes:\n      - ./db:/db\n";
        fs::write(t.join("workspaces/app/x/compose.yaml"), compose).unwrap();
        let files = compose_override(&t.join("app"), &t.join("workspaces/app/x"), "app-x").unwrap().unwrap();
        assert!(files.starts_with(&t.join("workspaces/app/x/compose.yaml").to_string_lossy().into_owned()));
        let written: serde_json::Value = serde_json::from_slice(&fs::read(override_path(&t.join("app"), "app-x")).unwrap()).unwrap();
        let services = written["services"].as_object().unwrap();
        assert_eq!(services.keys().collect::<Vec<_>>(), ["tool", "web"]);
        let mount = &services["web"]["volumes"][0];
        assert_eq!(mount["read_only"], true);
        assert_eq!(mount["source"], t.join("app/.git").canonicalize().unwrap().to_string_lossy().as_ref());
        fs::write(t.join("workspaces/app/x/compose.yaml"), "services:\n  db:\n    image: alpine\n").unwrap();
        assert_eq!(compose_override(&t.join("app"), &t.join("workspaces/app/x"), "app-x").unwrap(), None);
    }

    #[test]
    fn starts_from_what_it_can_reach() {
        let t = Scratch::new("base");
        fs::create_dir_all(t.join("solo")).unwrap();
        run_git(&t.join("solo"), &["init", "-q"]);
        run_git(&t.join("solo"), &["commit", "-q", "--allow-empty", "-m", "a"]);
        assert_eq!(base(&t.join("solo")), ("HEAD".to_string(), Vec::<String>::new()));
        run_git(&t, &["clone", "-q", "solo", "app"]);
        run_git(&t.join("app"), &["remote", "set-url", "origin", &t.join("nowhere").to_string_lossy()]);
        let (from, notes) = base(&t.join("app"));
        assert_eq!(from, "origin/main");
        assert!(notes.len() == 1 && notes[0].contains("couldn't fetch origin"), "{notes:?}");
    }

    #[test]
    fn includes_env_files_and_what_is_named() {
        let t = Scratch::new("include");
        let (main, root) = (t.join("main"), t.join("root"));
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(main.join("secrets")).unwrap();
        run_git(&main, &["init", "-q"]);
        fs::write(main.join(".gitignore"), ".env*\nsecrets/\ncache/\n").unwrap();
        fs::write(main.join(".worktreeinclude"), "secrets/app.key\n!.env.local\n").unwrap();
        for f in [".env", ".env.local", ".env.example", "secrets/app.key", "secrets/other.key", "cache/big"] {
            fs::create_dir_all(main.join(f).parent().unwrap()).unwrap();
            fs::write(main.join(f), f).unwrap();
        }
        let notes = include(&main, &root, &[]);
        assert_eq!(notes, ["from main: .env, secrets/app.key"]);
        assert!(root.join(".env").is_file() && root.join("secrets/app.key").is_file());
        for f in [".env.local", ".env.example", "secrets/other.key", "cache"] {
            assert!(!root.join(f).exists(), "{f}");
        }
    }
}
