//! The scenario `kept_merges`: the commits and refs the roots' flow relies
//! on, kept in a Store. The flow reads the same with an instance replaced
//! before every request as on one instance without a state, and two
//! instances at once lose no commit and no ref.

use std::sync::Arc;

use sandcastle_core::store::MemStore;
use serde_json::{Value, json};

use super::super::refs::node_id;
use super::drift::{read, send};
use super::kept::Late;
use super::scopes::{app_of, app_router, mint_on};
use super::*;

const HELLO: &str = "/repos/demo/hello";
const WEB: &str = "/repos/demo/web";
const INFRA: &str = "/repos/demo/infra";
/// The repository of Sandcastle's own merge, on the second installation.
const OURS: &str = "/repos/demo-second/hello";

/// The fake as a request meets it: an instance it names each time.
struct World<'a>(&'a (dyn Fn() -> Router + Sync));

impl World<'_> {
    async fn send(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let (code, answer) = send(&self.0(), (method, path), token, body).await;
        (code.as_u16(), answer)
    }

    /// `POST path`, answered `code`.
    async fn post(&self, path: &str, token: &str, body: Value, code: u16) -> Value {
        let (got, answer) = self.send("POST", path, token, body).await;
        assert_eq!(got, code, "{path}: {answer}");
        answer
    }

    async fn get(&self, path: &str) -> Value {
        read(&self.0(), path).await
    }

    async fn tip(&self, repo: &str, branch: &str) -> String {
        let tip = self.get(&format!("{repo}/branches/{branch}")).await;
        sha(&tip["commit"]["sha"])
    }

    /// A token that does all the roots' flow writes, of the installation.
    async fn token(&self, installation: u64) -> String {
        let (code, minted) = mint_on(&self.0(), installation, "").await;
        assert_eq!(code, StatusCode::CREATED, "{minted}");
        sha(&minted["token"])
    }

    /// The commit of the test merge of `pull` (its path) as Sandcastle
    /// creates it: of its tree and its parents.
    async fn merge_of(&self, repo: &str, pull: &str) -> Value {
        let shown = self.get(pull).await;
        let test = format!("{repo}/git/commits/{}", sha(&shown["merge_commit_sha"]));
        let test = self.get(&test).await;
        let parents = test["parents"].as_array().unwrap().iter();
        let parents: Vec<_> = parents.map(|p| p["sha"].clone()).collect();
        json!({"message": pull, "tree": test["tree"]["sha"], "parents": parents})
    }

    async fn commit(&self, repo: &str, token: &str, commit: Value) -> String {
        let path = format!("{repo}/git/commits");
        sha(&self.post(&path, token, commit, 201).await["sha"])
    }

    /// `updateRefs` of `repo`'s `main` from `before` to `after`: the type of
    /// its refusal, or null.
    async fn advance(&self, repo: &str, token: &str, before: &str, after: &str) -> Value {
        let id = node_id(repo.strip_prefix("/repos/").unwrap());
        let update = json!({"name": "refs/heads/main", "beforeOid": before, "afterOid": after});
        let input = json!({"repositoryId": id, "refUpdates": [update]});
        let body = json!({"query": "updateRefs", "variables": {"input": input}});
        let answer = self.post("/graphql", token, body, 200).await;
        answer["errors"][0]["type"].clone()
    }
}

fn sha(value: &Value) -> String {
    value.as_str().unwrap().to_owned()
}

/// A person's merges, each a commit of its own on `main`: `demo/hello#9` by
/// a merge commit, `demo/web#1`, pushed to before, squashed.
async fn merged_by_hand(w: &World<'_>) {
    let before = w.tip(HELLO, "main").await;
    let head = w.get(&format!("{HELLO}/pulls/9")).await["head"]["sha"].clone();
    let path = format!("/_stand{HELLO}/pulls/9/merge");
    w.post(&path, "", json!({}), 200).await;
    let tip = w.tip(HELLO, "main").await;
    let pull = w.get(&format!("{HELLO}/pulls/9")).await;
    assert_eq!(
        (&pull["merged"], &pull["merge_commit_sha"]),
        (&json!(true), &json!(tip))
    );
    let commit = w.get(&format!("{HELLO}/git/commits/{tip}")).await;
    assert_eq!(
        (&commit["parents"][0]["sha"], &commit["parents"][1]["sha"]),
        (&json!(before), &head)
    );

    let path = format!("/_stand{WEB}/pulls/1");
    w.post(&format!("{path}/push"), "", json!({}), 200).await;
    let squash = json!({"merge_method": "squash"});
    w.post(&format!("{path}/merge"), "", squash, 200).await;
    let pull = w.get(&format!("{WEB}/pulls/1")).await;
    let tip = w.tip(WEB, "main").await;
    assert_eq!(pull["merge_commit_sha"], json!(tip));
    let commit = w.get(&format!("{WEB}/git/commits/{tip}")).await;
    assert_eq!(commit["parents"].as_array().unwrap().len(), 1);
}

/// Sandcastle's merge of a PR created and pushed to: its advance meets the
/// base move armed before it, and is made again on the moved base, which
/// then moves on, with one more move armed. A status is on the merge's commit
/// and the drift issue is pinned. Returns the commits.
async fn merged_by_sandcastle(w: &World<'_>) -> [String; 3] {
    let token = &w.token(2).await;
    let asked = json!({"title": "t", "head": "pr-greeting", "base": "main"});
    let path = format!("{OURS}/pulls");
    let number = &w.post(&path, USERS[0].1, asked, 201).await["number"];
    let pull = &format!("{OURS}/pulls/{number}");
    w.post(&format!("/_stand{pull}/push"), "", json!({}), 200)
        .await;
    let base = w.tip(OURS, "main").await;
    let merge = w.merge_of(OURS, pull).await;
    let first = w.commit(OURS, token, merge).await;
    let push = format!("/_stand{OURS}/branches/main/push");
    let moved = json!({"files": {"BASE_MOVED.md": "moved\n"}, "armed": true});
    w.post(&push, "", moved, 200).await;
    let refused = w.advance(OURS, token, &base, &first).await;
    assert_eq!(refused, "STALE_DATA", "the armed move landed first");
    let moved = w.tip(OURS, "main").await;
    assert_ne!(moved, base);
    let merge = w.merge_of(OURS, pull).await;
    let second = w.commit(OURS, token, merge).await;
    assert_eq!(
        w.advance(OURS, token, &moved, &second).await,
        Value::Null,
        "advanced"
    );
    assert_eq!(w.get(pull).await["merge_commit_sha"], json!(second));
    let status = json!({"state": "failure", "context": "sandcastle/roots"});
    let path = format!("{OURS}/statuses/{second}");
    w.post(&path, token, status, 201).await;
    let after = json!({"files": {"NEWS": "after the merge\n"}});
    w.post(&push, "", after, 200).await;
    let issue = json!({"title": "Drift", "body": "of roots"});
    let issue = w.post(&format!("{OURS}/issues"), token, issue, 201).await;
    let pin = json!({"query": "pinIssue", "variables": {"input": {"issueId": issue["node_id"]}}});
    let pinned = w.post("/graphql", token, pin, 200).await;
    assert_eq!(pinned["errors"], Value::Null, "{pinned}");
    let armed = json!({"head_of": number, "armed": true});
    w.post(&push, "", armed, 200).await;
    [first, moved, second]
}

/// `demo/infra`'s `main` fast-forwarded to a branch, and a PR from one
/// deriving from that branch: its files are those changed from there. And a
/// test merge GitHub has not computed yet.
async fn forwarded_and_held(w: &World<'_>) {
    let forward = format!("/_stand{INFRA}/branches/main/push");
    w.post(&forward, "", json!({"to": "remote-pinned"}), 200)
        .await;
    let asked = json!({"title": "t", "head": "remote-pin-change", "base": "main"});
    let path = format!("{INFRA}/pulls");
    w.post(&path, USERS[0].1, asked, 201).await;
    let hold = format!("/_stand{HELLO}/pulls/10/test-merge");
    let (code, _, _) = call(&w.0(), post(&hold), "hold=pending").await;
    assert_eq!(code, StatusCode::OK);
}

/// Every read of these commits, refs, PRs, statuses, issues and pages from
/// `router`, each with what was read.
async fn seen(router: &Router, commits: &[String; 3]) -> Vec<(String, String)> {
    let mut paths = ["/_stand/update-refs", "/_stand/git-commits"]
        .map(str::to_owned)
        .to_vec();
    // a PR created is its repository's first, where the fixtures have none
    for (repo, pull) in [(HELLO, 9), (HELLO, 10), (WEB, 1), (OURS, 1), (INFRA, 1)] {
        let page = repo.strip_prefix("/repos").unwrap();
        paths.extend([
            format!("{repo}/pulls/{pull}"),
            format!("{repo}/pulls/{pull}/files"),
            format!("{repo}/pulls?state=all"),
            format!("{repo}/branches/main"),
            format!("{repo}/commits/main/statuses"),
            format!("{page}/tree/main"),
            format!("{page}/pull/{pull}"),
            format!("{page}/issues"),
        ]);
    }
    let tip = read(router, &format!("{OURS}/branches/main")).await;
    let tip = sha(&tip["commit"]["sha"]);
    for commit in commits {
        paths.extend([
            format!("{OURS}/git/commits/{commit}"),
            format!("{OURS}/commits/{commit}"),
            format!("{OURS}/commits/{commit}/status"),
            format!("{OURS}/compare/{commit}...{tip}"),
            format!("{OURS}/compare/{tip}...{commit}"),
            format!("/demo-second/hello/compare/{commit}...{tip}"),
            format!("/demo-second/hello/commit/{commit}"),
            format!("/demo-second/hello/tree/{commit}"),
            format!("/demo-second/hello/blob/{commit}/greeting.txt"),
        ]);
    }
    let mut seen = Vec::new();
    for path in paths {
        let (status, body) = get_from(router.clone(), &path).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        seen.push((path, String::from_utf8(body).unwrap()));
    }
    for commit in commits {
        let files = tarball(router.clone(), "demo-second/hello", commit).await;
        seen.push((format!("the tarball of {commit}"), format!("{files:?}")));
        let contents = format!("{OURS}/contents/greeting.txt?ref={commit}");
        let raw = api("GET", &contents, USERS[0].1)
            .header(header::ACCEPT, "application/vnd.github.raw+json");
        let (code, _, text) = call(router, raw, "").await;
        assert_eq!(code, StatusCode::OK, "{contents}");
        seen.push((contents, text));
    }
    seen
}

/// The whole flow, each request answered by an instance `next` gives.
async fn flow(next: &(dyn Fn() -> Router + Sync)) -> Vec<(String, String)> {
    let w = World(next);
    merged_by_hand(&w).await;
    let commits = merged_by_sandcastle(&w).await;
    forwarded_and_held(&w).await;
    seen(&next(), &commits).await
}

/// A merge commit and a squash by a person, Sandcastle's merge commit and
/// the base it advanced, the pushes, the base moves made and armed, the
/// statuses and the pinned issue: with a new instance on the same state for
/// every request, all of it reads as on one instance that keeps none.
#[tokio::test]
async fn kept_merges_read_the_same_from_a_new_instance() {
    let one = app_router();
    let without = flow(&|| one.clone()).await;
    let store = Arc::new(MemStore::default());
    let with = flow(&|| app_of(demo().with_state(store.clone()))).await;
    for (without, with) in without.iter().zip(&with) {
        assert_eq!(with, without);
    }
    let shown = |part: &str| with.iter().any(|(_, body)| body.contains(part));
    for part in [
        "sandcastle/roots",
        "class=\"pinned\"",
        "after the merge",
        "\"head_of\":1",
    ] {
        assert!(shown(part), "{part}");
    }
}

/// Two instances at once, each change of the second made on the state read
/// before the first wrote its own: both changes are there, a ref moves once
/// from one commit, and an `updateRefs` from a commit the ref left is refused
/// by either.
#[tokio::test]
async fn kept_merges_of_two_instances_lose_no_commit_and_no_ref() {
    let store = Arc::new(MemStore::default());
    let late = Arc::new(Late::over(store.clone()));
    let first = app_of(demo().with_state(store.clone()));
    let second = app_of(demo().with_state(late.clone()));
    let (get_first, get_second) = (|| first.clone(), || second.clone());
    let (a, b) = (World(&get_first), World(&get_second));
    let token = &a.token(1).await;

    // a push to a PR, and a person's merge of another
    late.arm();
    let push = format!("/_stand{HELLO}/pulls/3/push");
    let pushed = sha(&a.post(&push, "", json!({}), 200).await["sha"]);
    let merge = format!("/_stand{HELLO}/pulls/9/merge");
    b.post(&merge, "", json!({}), 200).await;
    let merged = a.tip(HELLO, "main").await;
    let pull = a.get(&format!("{HELLO}/pulls/9")).await;
    assert_eq!(pull["merge_commit_sha"], json!(merged));
    for w in [&a, &b] {
        assert_eq!(w.tip(HELLO, "pr-greeting").await, pushed);
        assert_eq!(w.tip(HELLO, "main").await, merged);
    }

    // two PRs opened, two commits created, each with its number and its SHA
    let opened = |head: &str| json!({"title": head, "head": head, "base": "main"});
    let path = format!("{WEB}/pulls");
    late.arm();
    let one = a.post(&path, USERS[0].1, opened("pr-greeting"), 201).await;
    let two = b.post(&path, USERS[0].1, opened("feature"), 201).await;
    let (one, two) = (&one["number"], &two["number"]);
    assert_ne!(one, two);
    for w in [&a, &b] {
        for (number, head) in [(one, "pr-greeting"), (two, "feature")] {
            let pull = w.get(&format!("{WEB}/pulls/{number}")).await;
            assert_eq!(pull["head"]["ref"], head, "{number}");
        }
    }
    let base = a.tip(WEB, "main").await;
    let pulls = [one, two].map(|n| format!("{WEB}/pulls/{n}"));
    let our_merge = a.merge_of(WEB, &pulls[0]).await;
    let their_merge = b.merge_of(WEB, &pulls[1]).await;
    late.arm();
    let ours = a.commit(WEB, token, our_merge).await;
    let theirs = b.commit(WEB, token, their_merge).await;

    // one tip, two advances: the one whose write is first has the ref
    late.arm();
    assert_eq!(a.advance(WEB, token, &base, &ours).await, Value::Null);
    let late_refused = b.advance(WEB, token, &base, &theirs).await;
    assert_eq!(late_refused, "STALE_DATA");
    let third = app_of(demo().with_state(store));
    let get_third = || third.clone();
    for w in [&a, &b, &World(&get_third)] {
        assert_eq!(w.tip(WEB, "main").await, ours);
        assert_eq!(w.get(&pulls[0]).await["merged"], true);
        assert_eq!(w.get(&pulls[1]).await["merged"], false);
        let refused = w.advance(WEB, token, &base, &theirs).await;
        assert_eq!(refused, "STALE_DATA");
        let created = w.get("/_stand/git-commits").await;
        let created = created["created"].as_array().unwrap().iter();
        let created: Vec<_> = created.map(|c| c["sha"].clone()).collect();
        assert_eq!(created, [json!(ours), json!(theirs)]);
        assert_eq!(w.tip(HELLO, "main").await, merged);
    }
}
