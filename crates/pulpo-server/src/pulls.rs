use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::proto::{Checks, PullInfo, PullState, Review};
use crate::{paths, server};

pub const POLL: Duration = Duration::from_secs(30);

// shortcut: one page of each list (100 checks, 100 threads of 50 comments, the last 50 reviews and 100 comments), page through them when a pull request outgrows that.
const QUERY: &str = "query($owner: String!, $repo: String!, $branch: String!) {
  viewer { login }
  repository(owner: $owner, name: $repo) {
    pullRequests(headRefName: $branch, first: 1, orderBy: {field: CREATED_AT, direction: DESC}) {
      nodes {
        number url state isDraft reviewDecision
        commits(last: 1) { nodes { commit { oid statusCheckRollup { state contexts(first: 100) { nodes {
          __typename
          ... on CheckRun { name conclusion detailsUrl databaseId }
          ... on StatusContext { context state targetUrl }
        } } } } } }
        reviewThreads(first: 100) { nodes { isResolved path line comments(first: 50) { nodes { id url body author { __typename login } authorAssociation } } } }
        reviews(last: 50) { nodes { id url body state author { __typename login } authorAssociation } }
        comments(last: 100) { nodes { id url body author { __typename login } authorAssociation } }
      }
    }
  }
}";

#[derive(Debug, Clone, PartialEq)]
pub struct Pull {
    /// `workspace` and `watching` are the server's to fill.
    pub info: PullInfo,
    /// The last commit.
    pub head: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    /// One entry of the message, already formatted.
    pub text: String,
}

/// The pull request of `branch`, checked out in `root`, from `gh`; `known` items were sent already.
pub fn fetch(root: &Path, branch: Option<&str>, known: impl Fn(&str) -> bool) -> Result<Option<Pull>, String> {
    let Some(branch) = branch else { return Ok(None) };
    let answer = gh(root, &["api", "graphql", "-f", &format!("query={QUERY}"), "-F", "owner={owner}", "-F", "repo={repo}", "-f", &format!("branch={branch}")])?;
    parse(&answer, known, |job| {
        let log = gh(root, &["run", "view", "--job", &job.to_string(), "--log-failed"]).ok()?;
        Some(clean_log(&String::from_utf8_lossy(&log)))
    })
}

/// What a failed job printed, from `gh run view --log-failed` lines (`<job>\t<step>\t<timestamp> <text>`).
// shortcut: the last 15 lines only, a long failure is one click away through the job link.
fn clean_log(raw: &str) -> String {
    let mut lines = vec![];
    let mut grouped = false;
    for line in raw.lines() {
        let text = line.splitn(3, '\t').nth(2).unwrap_or(line).replace('\u{feff}', "");
        let (stamp, rest) = text.split_once(' ').unwrap_or((&text, ""));
        let text = if stamp.starts_with(|c: char| c.is_ascii_digit()) && stamp.contains('T') && stamp.ends_with('Z') { rest } else { &text };
        let mut plain = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' if chars.next() == Some('[') => _ = chars.find(|c| ('@'..='~').contains(c)),
                '\x1b' => {}
                c => plain.push(c),
            }
        }
        if plain.starts_with("##[group]") {
            grouped = true;
        } else if grouped {
            grouped = !plain.starts_with("##[endgroup]");
        } else if !plain.trim().is_empty() {
            lines.push(plain.strip_prefix("##[error]").map_or(plain.clone(), |error| format!("Error: {error}")));
        }
    }
    lines[lines.len().saturating_sub(15)..].join("\n")
}

fn gh(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    crate::scripts::capture_login_env();
    let out = Command::new("gh").args(args).current_dir(root).env("PATH", crate::scripts::path()).env("GH_PROMPT_DISABLED", "1").output().map_err(|e| format!("gh: {e}"))?;
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

/// `log` gives the failed log of a GitHub Actions job, by id, asked only for checks not `known`.
pub fn parse(json: &[u8], known: impl Fn(&str) -> bool, log: impl Fn(u64) -> Option<String>) -> Result<Option<Pull>, String> {
    let answer: Value = serde_json::from_slice(json).map_err(|e| format!("gh's answer: {e}"))?;
    if let Some(errors) = answer.get("errors") {
        return Err(format!("gh: {errors}"));
    }
    let data = &answer["data"];
    let viewer = data["viewer"]["login"].as_str().unwrap_or_default();
    let pulls = data["repository"]["pullRequests"]["nodes"].as_array().ok_or("gh's answer has no pull requests")?;
    let Some(pr) = pulls.first() else { return Ok(None) };
    let state = match (pr["state"].as_str(), pr["isDraft"].as_bool()) {
        (Some("MERGED"), _) => PullState::Merged,
        (Some("CLOSED"), _) => PullState::Closed,
        (_, Some(true)) => PullState::Draft,
        _ => PullState::Open,
    };
    let review = match pr["reviewDecision"].as_str() {
        Some("APPROVED") => Some(Review::Approved),
        Some("CHANGES_REQUESTED") => Some(Review::ChangesRequested),
        _ => None,
    };
    let commit = &pr["commits"]["nodes"][0]["commit"];
    let oid = commit["oid"].as_str().unwrap_or_default();
    let rollup = &commit["statusCheckRollup"];
    let checks = match rollup["state"].as_str() {
        Some("SUCCESS") => Some(Checks::Passing),
        Some("FAILURE" | "ERROR") => Some(Checks::Failing),
        Some("PENDING" | "EXPECTED") => Some(Checks::Pending),
        _ => None,
    };

    let (mut items, mut unresolved, mut comments) = (vec![], 0, 0);
    let mut deliver = |node: &Value, heading: String| {
        if trusted(node, viewer) {
            let (id, url, body) = (string(&node["id"]), string(&node["url"]), string(&node["body"]));
            items.push(Item { id: id.into(), text: format!("{} {heading} ({url}):{}", string(&node["author"]["login"]), quote(body)) });
        }
    };
    for thread in nodes(&pr["reviewThreads"]) {
        let open = thread["isResolved"] == false;
        unresolved += open as u32;
        let place = match thread["line"].as_u64() {
            Some(line) => format!("{}:{line}", string(&thread["path"])),
            None => string(&thread["path"]).to_string(),
        };
        for comment in nodes(&thread["comments"]) {
            comments += 1;
            if open {
                deliver(comment, format!("commented on {place}"));
            }
        }
    }
    for review in nodes(&pr["reviews"]).iter().filter(|r| !string(&r["body"]).trim().is_empty()) {
        comments += 1;
        deliver(review, format!("reviewed ({})", string(&review["state"]).to_lowercase().replace('_', " ")));
    }
    for comment in nodes(&pr["comments"]) {
        comments += 1;
        deliver(comment, "commented".into());
    }
    for check in nodes(&rollup["contexts"]) {
        let (name, url, failed) = match check["__typename"].as_str() {
            Some("CheckRun") => (string(&check["name"]), string(&check["detailsUrl"]), matches!(check["conclusion"].as_str(), Some("FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE" | "ACTION_REQUIRED"))),
            _ => (string(&check["context"]), string(&check["targetUrl"]), matches!(check["state"].as_str(), Some("FAILURE" | "ERROR"))),
        };
        if !failed {
            continue;
        }
        let id = format!("check:{oid}:{name}");
        let mut text = format!("Check {name} failed on {} ({url})", oid.get(..7).unwrap_or(oid));
        if url.contains("/actions/runs/")
            && !known(&id)
            && let Some(log) = check["databaseId"].as_u64().and_then(&log)
        {
            text += &format!(":{}", quote(&log));
        }
        items.push(Item { id, text });
    }

    let info = PullInfo { workspace: 0, number: pr["number"].as_u64().ok_or("gh's answer has no pull request number")?, url: string(&pr["url"]).into(), state, review, checks, unresolved, comments, watching: false };
    Ok(Some(Pull { info, head: oid.into(), items }))
}

/// Nothing from a stranger, or from the viewer, reaches the agent.
fn trusted(node: &Value, viewer: &str) -> bool {
    let login = string(&node["author"]["login"]);
    let member = matches!(node["authorAssociation"].as_str(), Some("OWNER" | "MEMBER" | "COLLABORATOR"));
    let bot = node["author"]["__typename"] == "Bot" || login.ends_with("[bot]");
    !login.is_empty() && login != viewer && (member || bot)
}

fn nodes(list: &Value) -> &[Value] {
    list["nodes"].as_array().map_or(&[], Vec::as_slice)
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn quote(text: &str) -> String {
    text.trim().lines().map(|line| format!("\n  > {line}")).collect()
}

pub fn message(number: u64, url: &str, items: &[Item]) -> String {
    let list: Vec<String> = items.iter().map(|item| format!("- {}", item.text)).collect();
    format!("New feedback on pull request #{number} ({url}):\n\n{}\n\nPropose what to do about it, and don't push without asking me first.", list.join("\n"))
}

#[derive(Default)]
pub struct Schedule {
    next: Option<Instant>,
    soon: bool,
    asked: bool,
    quiet: u32,
    errors: u32,
    /// The branch whose pull request is merged or closed: gh isn't asked again until the branch changes.
    pub done: Option<String>,
}

impl Schedule {
    pub fn due(&self, now: Instant) -> bool {
        !self.asked && (self.soon || self.next.is_none_or(|next| now >= next))
    }

    pub fn ask(&mut self) {
        (self.asked, self.soon) = (true, false);
    }

    /// At once, or once the poll under way answers.
    pub fn poll_now(&mut self) {
        self.soon = true;
    }

    /// `same`: the same answer as the last poll.
    pub fn polled(&mut self, now: Instant, poll: Duration, failed: bool, same: bool) {
        self.asked = false;
        (self.errors, self.quiet) = match (failed, same) {
            (true, _) => (self.errors + 1, 0),
            (false, true) => (0, self.quiet + 1),
            (false, false) => (0, 0),
        };
        let wait = match self.errors {
            0 if self.quiet >= 10 => poll * 4,
            0 => poll,
            n => (poll * 2u32.pow(n.min(4))).min(poll * 10),
        };
        self.next = Some(now + wait);
    }
}

/// What each workspace's agent was sent, the workspaces whose feedback isn't sent, and the last pull requests seen.
#[derive(Serialize, Deserialize, Default, Debug, PartialEq)]
pub struct Store {
    /// The url of the pull request the ids belong to, and the ids.
    delivered: HashMap<u64, (String, Vec<String>)>,
    pub off: Vec<u64>,
    #[serde(default)]
    pub pulls: Vec<PullInfo>,
}

fn store_file() -> PathBuf {
    paths::state_dir().join(if server::nested() { "pulls-nested.json" } else { "pulls.json" })
}

impl Store {
    pub fn load() -> Store {
        fs::read(store_file()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        if let Err(e) = serde_json::to_vec(self).map_err(io::Error::from).and_then(|json| server::write_private(&store_file(), &json)) {
            eprintln!("saving the pull request feedback sent: {e}");
        }
    }

    /// The items not sent yet; the first time a pull request is seen, `None`: everything already there counts as sent.
    pub fn fresh(&mut self, workspace: u64, url: &str, items: &[Item]) -> Option<Vec<Item>> {
        match self.delivered.get(&workspace) {
            Some((seen, sent)) if seen == url => Some(items.iter().filter(|i| !sent.contains(&i.id)).cloned().collect()),
            _ => {
                self.delivered.insert(workspace, (url.into(), items.iter().map(|i| i.id.clone()).collect()));
                None
            }
        }
    }

    pub fn mark(&mut self, workspace: u64, items: &[Item]) {
        if let Some((_, sent)) = self.delivered.get_mut(&workspace) {
            sent.extend(items.iter().map(|i| i.id.clone()));
        }
    }

    pub fn known(&self, workspace: u64) -> Vec<String> {
        self.delivered.get(&workspace).map(|(_, sent)| sent.clone()).unwrap_or_default()
    }

    /// Whether it dropped anything.
    pub fn retain(&mut self, keep: impl Fn(u64) -> bool) -> bool {
        let before = (self.delivered.len(), self.off.len(), self.pulls.len());
        self.delivered.retain(|id, _| keep(*id));
        self.off.retain(|id| keep(*id));
        self.pulls.retain(|p| keep(p.workspace));
        before != (self.delivered.len(), self.off.len(), self.pulls.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_a_failed_log() {
        let raw = [
            "\u{feff}2026-11-27T19:13:16.6755299Z ##[group]Run set -eu",
            "2026-11-27T19:13:16.6765011Z \x1b[36;1mset -eu\x1b[0m",
            "2026-11-27T19:13:16.6765522Z \x1b[36;1mcase \"$(cat .github/fake-feedback)\" in\x1b[0m",
            "2026-11-27T19:13:16.6766128Z \x1b[36;1mesac\x1b[0m",
            "2026-11-27T19:13:16.6767001Z shell: /usr/bin/bash -e {0}",
            "2026-11-27T19:13:16.6767540Z ##[endgroup]",
            "2026-11-27T19:13:16.7012345Z mode: fail",
            "2026-11-27T19:13:16.7013456Z \x1b[31mschema check: usage_records has no index on recorded_at\x1b[0m",
            "2026-11-27T19:13:16.7014567Z ",
            "2026-11-27T19:13:16.7120000Z ##[error]Process completed with exit code 1.",
        ]
        .map(|line| format!("feedback\tAct on .github/fake-feedback\t{line}"))
        .join("\n");
        assert_eq!(clean_log(&raw), "mode: fail\nschema check: usage_records has no index on recorded_at\nError: Process completed with exit code 1.");
    }

    fn pull(json: &str) -> Pull {
        parse(json.as_bytes(), |_| false, |_| None).unwrap().unwrap()
    }

    #[test]
    fn reads_state_review_checks_and_counts() {
        let json = r#"{"data":{"viewer":{"login":"me"},"repository":{"pullRequests":{"nodes":[{
            "number":15177,"url":"https://github.com/o/r/pull/15177","state":"OPEN","isDraft":false,"reviewDecision":"CHANGES_REQUESTED",
            "commits":{"nodes":[{"commit":{"oid":"d08212be6b6932c9206eab7c884d544bbea2fcfc","statusCheckRollup":{"state":"PENDING","contexts":{"nodes":[]}}}}]},
            "reviewThreads":{"nodes":[
                {"isResolved":false,"path":"api/client.go","line":371,"comments":{"nodes":[
                    {"id":"PRRC_1","url":"https://github.com/o/r/pull/15177#discussion_r1","body":"Reuse the helper.","author":{"__typename":"User","login":"ann"},"authorAssociation":"MEMBER"},
                    {"id":"PRRC_2","url":"https://github.com/o/r/pull/15177#discussion_r2","body":"Agreed.","author":{"__typename":"User","login":"bob"},"authorAssociation":"MEMBER"}]}},
                {"isResolved":true,"path":"api/api.go","line":null,"comments":{"nodes":[
                    {"id":"PRRC_3","url":"https://github.com/o/r/pull/15177#discussion_r3","body":"Done.","author":{"__typename":"User","login":"ann"},"authorAssociation":"MEMBER"}]}}]},
            "reviews":{"nodes":[
                {"id":"PRR_1","url":"https://github.com/o/r/pull/15177#pullrequestreview-1","body":"A few things.\nSee inline.","state":"CHANGES_REQUESTED","author":{"__typename":"User","login":"ann"},"authorAssociation":"MEMBER"},
                {"id":"PRR_2","url":"https://github.com/o/r/pull/15177#pullrequestreview-2","body":"","state":"APPROVED","author":{"__typename":"User","login":"bob"},"authorAssociation":"MEMBER"}]},
            "comments":{"nodes":[
                {"id":"IC_1","url":"https://github.com/o/r/pull/15177#issuecomment-1","body":"Thanks for your pull request!","author":{"__typename":"Bot","login":"github-actions"},"authorAssociation":"CONTRIBUTOR"}]}
        }]}}}}"#;
        let p = pull(json);
        assert_eq!(p.info, PullInfo { workspace: 0, number: 15177, url: "https://github.com/o/r/pull/15177".into(), state: PullState::Open, review: Some(Review::ChangesRequested), checks: Some(Checks::Pending), unresolved: 1, comments: 5, watching: false });
        assert_eq!(p.head, "d08212be6b6932c9206eab7c884d544bbea2fcfc");
        assert_eq!(p.items[0].text, "ann commented on api/client.go:371 (https://github.com/o/r/pull/15177#discussion_r1):\n  > Reuse the helper.");
        assert_eq!(p.items[2].text, "ann reviewed (changes requested) (https://github.com/o/r/pull/15177#pullrequestreview-1):\n  > A few things.\n  > See inline.");
        assert_eq!(message(15177, &p.info.url, &p.items[..1]), "New feedback on pull request #15177 (https://github.com/o/r/pull/15177):\n\n- ann commented on api/client.go:371 (https://github.com/o/r/pull/15177#discussion_r1):\n  > Reuse the helper.\n\nPropose what to do about it, and don't push without asking me first.");

        let states = [("OPEN", true, PullState::Draft), ("MERGED", false, PullState::Merged), ("CLOSED", true, PullState::Closed)];
        for (state, draft, want) in states {
            let json = json.replace(r#""state":"OPEN","isDraft":false"#, &format!(r#""state":"{state}","isDraft":{draft}"#));
            assert_eq!(pull(&json).info.state, want);
        }
        for (rollup, want) in [("SUCCESS", Some(Checks::Passing)), ("ERROR", Some(Checks::Failing)), ("EXPECTED", Some(Checks::Pending))] {
            assert_eq!(pull(&json.replace(r#""state":"PENDING""#, &format!(r#""state":"{rollup}""#))).info.checks, want);
        }
        let bare = json.replace(r#"{"state":"PENDING","contexts":{"nodes":[]}}"#, "null").replace(r#""reviewDecision":"CHANGES_REQUESTED""#, r#""reviewDecision":null"#);
        assert_eq!((pull(&bare).info.checks, pull(&bare).info.review), (None, None));
    }

    #[test]
    fn only_trusted_authors_are_delivered() {
        let comment = |id: &str, kind: &str, login: &str, association: &str| format!(r#"{{"id":"{id}","url":"u/{id}","body":"from {login}","author":{{"__typename":"{kind}","login":"{login}"}},"authorAssociation":"{association}"}}"#);
        let json = format!(
            r#"{{"data":{{"viewer":{{"login":"me"}},"repository":{{"pullRequests":{{"nodes":[{{"number":1,"url":"u","state":"OPEN","isDraft":false,"reviewDecision":null,"commits":{{"nodes":[]}},
            "reviewThreads":{{"nodes":[{{"isResolved":false,"path":"a.rs","line":3,"comments":{{"nodes":[{},{},{}]}}}},{{"isResolved":true,"path":"b.rs","line":1,"comments":{{"nodes":[{}]}}}}]}},
            "reviews":{{"nodes":[{}]}},
            "comments":{{"nodes":[{},{},{},{}]}}}}]}}}}}}}}"#,
            comment("outsider", "User", "stranger", "NONE"),
            comment("viewer", "User", "me", "OWNER"),
            comment("member", "User", "ann", "MEMBER"),
            comment("resolved", "User", "ann", "MEMBER"),
            comment("contributor", "User", "drive-by", "CONTRIBUTOR"),
            comment("bot", "Bot", "copilot-pull-request-reviewer", "CONTRIBUTOR"),
            comment("app", "User", "renovate[bot]", "NONE"),
            comment("first", "User", "newcomer", "FIRST_TIMER"),
            comment("owner", "User", "boss", "OWNER"),
        );
        let p = pull(&json);
        assert_eq!(p.items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["member", "bot", "app", "owner"]);
        assert_eq!(p.info.comments, 9);
        assert_eq!(p.info.unresolved, 1);
    }

    #[test]
    fn failing_checks_are_items_per_commit() {
        let json = r#"{"data":{"viewer":{"login":"me"},"repository":{"pullRequests":{"nodes":[{"number":2,"url":"u","state":"OPEN","isDraft":false,"reviewDecision":null,
            "commits":{"nodes":[{"commit":{"oid":"31514b61d0d70cd4150b473d0f61488a72b0116d","statusCheckRollup":{"state":"FAILURE","contexts":{"nodes":[
                {"__typename":"CheckRun","name":"lint","conclusion":"SUCCESS","detailsUrl":"https://github.com/o/r/actions/runs/1/job/11","databaseId":11},
                {"__typename":"CheckRun","name":"build (ubuntu-latest)","conclusion":"FAILURE","detailsUrl":"https://github.com/o/r/actions/runs/2/job/22","databaseId":22},
                {"__typename":"CheckRun","name":"deploy","conclusion":"TIMED_OUT","detailsUrl":"https://ci.example.com/9","databaseId":33},
                {"__typename":"StatusContext","context":"ci/legacy","state":"ERROR","targetUrl":"https://ci.example.com/7"},
                {"__typename":"StatusContext","context":"ci/ok","state":"SUCCESS","targetUrl":null}]}}}}]},
            "reviewThreads":{"nodes":[]},"reviews":{"nodes":[]},"comments":{"nodes":[]}}]}}}}"#;
        let log = |job| (job == 22 || job == 33).then(|| "line 1\nerror: boom".to_string());
        let p = parse(json.as_bytes(), |_| false, log).unwrap().unwrap();
        assert_eq!(p.info.checks, Some(Checks::Failing));
        let ids: Vec<&str> = p.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["check:31514b61d0d70cd4150b473d0f61488a72b0116d:build (ubuntu-latest)", "check:31514b61d0d70cd4150b473d0f61488a72b0116d:deploy", "check:31514b61d0d70cd4150b473d0f61488a72b0116d:ci/legacy"]);
        assert_eq!(p.items[0].text, "Check build (ubuntu-latest) failed on 31514b6 (https://github.com/o/r/actions/runs/2/job/22):\n  > line 1\n  > error: boom");
        assert_eq!(p.items[1].text, "Check deploy failed on 31514b6 (https://ci.example.com/9)", "only GitHub Actions logs are fetched");
        let sent = parse(json.as_bytes(), |id| id.ends_with(":build (ubuntu-latest)"), |_| panic!("the log of a check already sent")).unwrap().unwrap();
        assert_eq!(sent.items[0].text, "Check build (ubuntu-latest) failed on 31514b6 (https://github.com/o/r/actions/runs/2/job/22)");
        let next = json.replace("31514b61d0d70cd4150b473d0f61488a72b0116d", "aaaaaaa");
        assert_eq!(parse(next.as_bytes(), |_| false, |_| None).unwrap().unwrap().items[0].id, "check:aaaaaaa:build (ubuntu-latest)");
    }

    #[test]
    fn no_pull_request_is_none_and_bad_json_is_an_error() {
        assert_eq!(parse(br#"{"data":{"viewer":{"login":"me"},"repository":{"pullRequests":{"nodes":[]}}}}"#, |_| false, |_| None), Ok(None));
        assert!(parse(b"not json", |_| false, |_| None).is_err());
        assert!(parse(br#"{"data":{"repository":null},"errors":[{"message":"Could not resolve to a Repository"}]}"#, |_| false, |_| None).is_err());
        assert!(parse(br#"{"data":{}}"#, |_| false, |_| None).is_err());
    }

    #[test]
    fn polls_on_a_backoff_and_at_once_after_a_turn() {
        let (poll, t) = (Duration::from_secs(30), Instant::now());
        let mut s = Schedule::default();
        assert!(s.due(t));
        s.ask();
        assert!(!s.due(t));
        s.polled(t, poll, false, false);
        assert!(!s.due(t + poll - Duration::from_secs(1)) && s.due(t + poll));
        let wait = |s: &mut Schedule, failed, same| {
            s.ask();
            s.polled(t, poll, failed, same);
            (1..=600).find(|&secs| s.due(t + Duration::from_secs(secs))).unwrap()
        };
        let quiet: Vec<u64> = (0..11).map(|_| wait(&mut s, false, true)).collect();
        assert_eq!(quiet, [30, 30, 30, 30, 30, 30, 30, 30, 30, 120, 120]);
        assert_eq!(wait(&mut s, false, false), 30);
        let errors: Vec<u64> = (0..5).map(|_| wait(&mut s, true, true)).collect();
        assert_eq!(errors, [60, 120, 240, 300, 300]);
        assert_eq!(wait(&mut s, false, true), 30);
        s.poll_now();
        assert!(s.due(t));
        s.ask();
        s.poll_now();
        assert!(!s.due(t), "one poll at a time");
        s.polled(t, poll, false, true);
        assert!(s.due(t), "the end of a turn during a poll asks again once it answers");
    }

    #[test]
    fn items_are_new_once() {
        crate::paths::use_test_root(&crate::scratch("pulls-store"));
        fs::create_dir_all(paths::state_dir()).unwrap();
        let item = |id: &str| Item { id: id.into(), text: format!("text of {id}") };
        let mut store = Store::load();
        let seven = "https://github.com/o/r/pull/7";
        assert_eq!(store.fresh(1, seven, &[item("old")]), None, "what is there the first time is never sent");
        assert_eq!(store.fresh(1, seven, &[item("old"), item("new")]), Some(vec![item("new")]));
        assert_eq!(store.fresh(1, seven, &[item("old"), item("new")]), Some(vec![item("new")]), "held until it is marked sent");
        store.mark(1, &[item("new")]);
        assert_eq!(store.fresh(1, seven, &[item("old"), item("new")]), Some(vec![]));
        assert_eq!(store.known(1), ["old", "new"]);
        let eight = "https://github.com/o/r/pull/8";
        assert_eq!(store.fresh(1, eight, &[item("history")]), None, "another branch's pull request starts over");
        assert_eq!(store.fresh(1, eight, &[item("history"), item("old")]), Some(vec![item("old")]));
        assert_eq!(store.known(1), ["history"]);
        store.off.push(2);
        store.save();
        let mut back = Store::load();
        assert_eq!(back, store);
        assert!(!back.retain(|id| id < 3));
        assert!(back.retain(|id| id != 1));
        assert_eq!((back.fresh(1, eight, &[item("history")]), back.off), (None, vec![2]));
    }
}
