use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::proto::{Checks, PullInfo, PullState, Review};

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

/// The pull request of the branch checked out in `root`, from `gh`.
pub fn fetch(root: &Path) -> Result<Option<Pull>, String> {
    let Some(branch) = crate::git::branch(root) else { return Ok(None) };
    let answer = gh(root, &["api", "graphql", "-f", &format!("query={QUERY}"), "-F", "owner={owner}", "-F", "repo={repo}", "-f", &format!("branch={branch}")])?;
    parse(&answer, |job| {
        let log = gh(root, &["run", "view", "--job", &job.to_string(), "--log-failed"]).ok()?;
        let log = String::from_utf8_lossy(&log);
        let lines: Vec<&str> = log.lines().collect();
        Some(lines[lines.len().saturating_sub(40)..].join("\n"))
    })
}

fn gh(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    crate::scripts::capture_login_env();
    let out = Command::new("gh").args(args).current_dir(root).env("PATH", crate::scripts::path()).env("GH_PROMPT_DISABLED", "1").output().map_err(|e| format!("gh: {e}"))?;
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

/// `log` gives the failed log of a GitHub Actions job, by id.
pub fn parse(json: &[u8], log: impl Fn(u64) -> Option<String>) -> Result<Option<Pull>, String> {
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
        let mut text = format!("Check {name} failed on {} ({url})", oid.get(..7).unwrap_or(oid));
        if url.contains("/actions/runs/")
            && let Some(log) = check["databaseId"].as_u64().and_then(&log)
        {
            text += &format!(":{}", quote(&log));
        }
        items.push(Item { id: format!("check:{oid}:{name}"), text });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(json: &str) -> Pull {
        parse(json.as_bytes(), |_| None).unwrap().unwrap()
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
        let p = parse(json.as_bytes(), log).unwrap().unwrap();
        assert_eq!(p.info.checks, Some(Checks::Failing));
        let ids: Vec<&str> = p.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["check:31514b61d0d70cd4150b473d0f61488a72b0116d:build (ubuntu-latest)", "check:31514b61d0d70cd4150b473d0f61488a72b0116d:deploy", "check:31514b61d0d70cd4150b473d0f61488a72b0116d:ci/legacy"]);
        assert_eq!(p.items[0].text, "Check build (ubuntu-latest) failed on 31514b6 (https://github.com/o/r/actions/runs/2/job/22):\n  > line 1\n  > error: boom");
        assert_eq!(p.items[1].text, "Check deploy failed on 31514b6 (https://ci.example.com/9)", "only GitHub Actions logs are fetched");
        let next = json.replace("31514b61d0d70cd4150b473d0f61488a72b0116d", "aaaaaaa");
        assert_eq!(parse(next.as_bytes(), |_| None).unwrap().unwrap().items[0].id, "check:aaaaaaa:build (ubuntu-latest)");
    }

    #[test]
    fn no_pull_request_is_none_and_bad_json_is_an_error() {
        assert_eq!(parse(br#"{"data":{"viewer":{"login":"me"},"repository":{"pullRequests":{"nodes":[]}}}}"#, |_| None), Ok(None));
        assert!(parse(b"not json", |_| None).is_err());
        assert!(parse(br#"{"data":{"repository":null},"errors":[{"message":"Could not resolve to a Repository"}]}"#, |_| None).is_err());
        assert!(parse(br#"{"data":{}}"#, |_| None).is_err());
    }
}
