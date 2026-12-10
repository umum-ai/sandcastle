//! What drift reporting needs of GitHub: commit statuses, issues opened,
//! edited, listed and pinned, the pages that show them, and the commit a
//! merge put on the base.

use std::sync::Arc;

use sandcastle_core::clock::ManualClock;
use serde_json::{Value, json};

use super::hooks::{Hook, fake, log};
use super::scopes::{app_router, mint_on};
use super::*;

const REPO: &str = "/repos/demo/hello";

/// A token of `router` with `permissions` alone.
pub(super) async fn token(router: &Router, permissions: Value) -> String {
    let body = json!({"permissions": permissions}).to_string();
    let (status, minted) = mint_on(router, 1, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{minted}");
    minted["token"].as_str().unwrap().to_owned()
}

/// `method path` with `token` and `body` as JSON: its status and its JSON.
pub(super) async fn send(
    router: &Router,
    (method, path): (&str, &str),
    token: &str,
    body: Value,
) -> (StatusCode, Value) {
    let (status, _, answer) = call(router, api(method, path, token), &body.to_string()).await;
    (status, serde_json::from_str(&answer).unwrap_or_default())
}

pub(super) async fn read(router: &Router, path: &str) -> Value {
    let (status, body) = get_from(router.clone(), path).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    serde_json::from_slice(&body).unwrap()
}

pub(super) async fn shown(router: &Router, path: &str) -> String {
    let (status, body) = get_from(router.clone(), path).await;
    assert_eq!(status, StatusCode::OK, "{path}");
    String::from_utf8(body).unwrap()
}

pub(super) async fn stand(router: &Router, path: &str, form: &str) -> (StatusCode, Value) {
    let (status, _, body) = call(router, post(&format!("/_stand/{path}")), form).await;
    (status, serde_json::from_str(&body).unwrap_or_default())
}

/// The latest status of each context, and their combined state.
async fn commit_statuses(router: &Router) {
    let token = &token(router, json!({"statuses": "write"})).await;
    let head = read(router, &format!("{REPO}/pulls/3")).await["head"]["sha"].clone();
    let head = head.as_str().unwrap();
    let path = &format!("{REPO}/statuses/{head}");
    let combined = &format!("{REPO}/commits/{head}/status");
    let none = read(router, combined).await;
    assert_eq!(
        (&none["state"], &none["total_count"], &none["statuses"]),
        (&json!("pending"), &json!(0), &json!([]))
    );
    let mut ids = Vec::new();
    for (context, state, now) in [
        ("drift", "success", "success"),
        ("ci", "pending", "pending"),
        ("drift", "error", "failure"),
        ("ci", "success", "failure"),
        ("drift", "success", "success"),
    ] {
        let status = json!({"state": state, "context": context, "description": "<b>1 root</b>", "target_url": "https://drift.test/run"});
        let (code, made) = send(router, ("POST", path), token, status.clone()).await;
        assert_eq!(code, StatusCode::CREATED, "{made}");
        for field in ["state", "context", "description", "target_url"] {
            assert_eq!(made[field], status[field]);
        }
        assert_eq!(made["creator"]["login"], BOT_LOGIN);
        assert!(made["created_at"].is_string());
        ids.push(made["id"].clone());
        assert_eq!(read(router, combined).await["state"], now);
    }
    let seen = read(router, combined).await;
    let latest = seen["statuses"].as_array().unwrap().iter();
    let latest: Vec<_> = latest.map(|s| s["id"].clone()).collect();
    assert_eq!(latest, [ids[4].clone(), ids[3].clone()]);
    assert_eq!(
        (&seen["sha"], &seen["total_count"]),
        (&json!(head), &json!(2))
    );
    ids.reverse();
    let all = read(
        router,
        &format!("{REPO}/commits/{head}/statuses?per_page=2"),
    )
    .await;
    let all: Vec<_> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].clone())
        .collect();
    assert_eq!(all, ids[..2], "newest first, a page");

    // `context` is `default` when none is given
    let (_, made) = send(router, ("POST", path), token, json!({"state": "failure"})).await;
    assert_eq!(made["context"], "default");

    for page in [
        "/demo/hello/pull/3".into(),
        format!("/demo/hello/commit/{head}"),
    ] {
        let page = shown(router, &page).await;
        assert!(page.contains("<b class=\"context\">drift</b> <span class=\"state\">success</span> &lt;b&gt;1 root&lt;/b&gt; <a href=\"https://drift.test/run\">"), "{page}");
    }

    // refused: a token without the permission, a user's, GitHub's 422s
    let success = json!({"state": "success"});
    let read_only = &self::token(router, json!({"contents": "write"})).await;
    let forbidden = send(router, ("POST", path), read_only, success.clone()).await;
    assert_eq!(forbidden.0, StatusCode::FORBIDDEN);
    let user = send(router, ("POST", path), USERS[0].1, success.clone()).await;
    assert_eq!(user.0, StatusCode::UNAUTHORIZED);
    let unknown = &format!("{REPO}/statuses/{}", "0".repeat(40));
    for (path, body) in [
        (path, json!({"state": "green"})),
        (path, json!({})),
        (
            path,
            json!({"state": "success", "description": "x".repeat(141)}),
        ),
        (
            path,
            json!({"state": "success", "target_url": "javascript:alert(1)"}),
        ),
        (unknown, success.clone()),
        (&format!("{REPO}/statuses/main"), success.clone()),
    ] {
        let (code, refusal) = send(router, ("POST", path), token, body).await;
        assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY, "{refusal}");
    }
}

/// Issues opened, edited and listed with the repository's PRs.
async fn opened_issues(router: &Router, token: &str) {
    let path = &format!("{REPO}/issues");
    let asked = json!({"title": "Drift <of> roots", "body": "a <root>"});
    let (code, issue) = send(router, ("POST", path), token, asked.clone()).await;
    assert_eq!(code, StatusCode::CREATED, "{issue}");
    assert_eq!(issue["number"], 12, "above #11, the last PR");
    assert_eq!(issue["user"]["login"], BOT_LOGIN);
    let one = &format!("{path}/12");
    assert_eq!(read(router, one).await, issue);

    let closed = json!({"state": "closed", "title": "Drift <now>"});
    let (code, edited) = send(router, ("PATCH", one), token, closed).await;
    assert_eq!(code, StatusCode::OK, "{edited}");
    assert_eq!(
        (&edited["state"], &edited["title"], &edited["body"]),
        (&json!("closed"), &json!("Drift <now>"), &json!("a <root>"))
    );
    let numbers = async |query: &str| {
        let listed = read(router, &format!("{path}{query}")).await;
        let listed = listed.as_array().unwrap().clone();
        listed
            .iter()
            .map(|i| i["number"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(numbers("").await, [10, 9, 8, 7, 5, 3, 2, 1]);
    assert_eq!(numbers("?state=closed").await, [12, 11, 6, 4]);
    assert_eq!(numbers("?state=all&per_page=3&page=2").await, [9, 8, 7]);
    let listed = read(router, &format!("{path}?state=all")).await;
    assert!(listed[0].get("pull_request").is_none());
    assert!(listed[1]["pull_request"].is_object(), "#11 is a PR");
    let open = json!({"state": "open", "body": "b [log](https://log.test) <script>"});
    let (_, edited) = send(router, ("PATCH", one), token, open).await;
    assert_eq!(edited["state"], "open");
    let page = shown(router, "/demo/hello/issues/12").await;
    assert!(page.contains("<h1>Drift &lt;now&gt;</h1>"), "{page}");
    assert!(
        page.contains("b <a href=\"https://log.test\">log</a> &lt;script&gt;"),
        "{page}"
    );
    // a fixture is edited too, and the next PR is numbered above the issue
    let (code, edited) = send(
        router,
        ("PATCH", &format!("{path}/7")),
        token,
        json!({"body": "x"}),
    )
    .await;
    assert_eq!((code, &edited["body"]), (StatusCode::OK, &json!("x")));
    let pull = json!({"title": "t", "head": "feature", "base": "main"});
    let (_, pull) = send(router, ("POST", &format!("{REPO}/pulls")), USERS[0].1, pull).await;
    assert_eq!(pull["number"], 13);

    let write = &self::token(router, json!({"contents": "write", "issues": "read"})).await;
    for (method, path, token, body, code) in [
        ("POST", path.as_str(), write.as_str(), asked.clone(), 403),
        ("PATCH", one, write, json!({"body": ""}), 403),
        ("POST", path, "gho_unknown", asked, 401),
        ("POST", path, token, json!({"body": "no title"}), 422),
        ("PATCH", one, token, json!({"state": "merged"}), 422),
        (
            "PATCH",
            &format!("{path}/99"),
            token,
            json!({"body": ""}),
            404,
        ),
        (
            "PATCH",
            &format!("{path}/3"),
            token,
            json!({"body": ""}),
            501,
        ),
    ] {
        let (got, refusal) = send(router, (method, path), token, body).await;
        assert_eq!(got.as_u16(), code, "{method} {path}: {refusal}");
    }

    // an answer lost: the issue is opened
    let (_, armed) = stand(router, "issues/drop-next", "").await;
    assert_eq!(armed, json!({"drop_next": true}));
    for (code, number) in [(StatusCode::BAD_GATEWAY, 14), (StatusCode::CREATED, 15)] {
        let (got, _) = send(router, ("POST", path), token, json!({"title": "Lost"})).await;
        assert_eq!(got, code);
        assert_eq!(numbers("").await[0], number);
    }
    stand(router, "issues/drop-next", "").await;
    let edit = ("PATCH", &*format!("{path}/15"));
    for (code, body) in [(StatusCode::BAD_GATEWAY, "a"), (StatusCode::OK, "b")] {
        let (got, _) = send(router, edit, token, json!({"body": body})).await;
        assert_eq!(got, code);
        assert_eq!(
            read(router, &format!("{REPO}/issues/15")).await["body"],
            body
        );
    }
}

/// `pinIssue` or `unpinIssue` of `id`: the answer.
async fn mutate(router: &Router, token: &str, mutation: &str, id: &Value) -> Value {
    let query =
        format!("mutation($input: X!) {{ {mutation}(input: $input) {{ issue {{ number }} }} }}");
    let body = json!({"query": query, "variables": {"input": {"issueId": id}}});
    let (code, answer) = send(router, ("POST", "/graphql"), token, body).await;
    assert_eq!(code, StatusCode::OK, "{answer}");
    answer
}

/// At most three issues pinned, by the API or by a person, first on the
/// issues' page.
async fn pinned_issues(router: &Router, token: &str) {
    let mut ids = Vec::new();
    for n in [1, 2, 7, 8, 3] {
        let issue = read(router, &format!("{REPO}/issues/{n}")).await;
        ids.push(issue["node_id"].clone());
    }
    for id in [&ids[1], &ids[1], &ids[0]] {
        let pinned = mutate(router, token, "pinIssue", id).await;
        assert!(
            pinned["data"]["pinIssue"]["issue"]["number"].is_u64(),
            "{pinned}"
        );
        assert!(pinned.get("errors").is_none());
    }
    let pin = |n: u64, what: &str| format!("repos/demo/hello/issues/{n}/{what}");
    let (code, pinned) = stand(router, &pin(7, "pin"), "").await;
    assert_eq!(
        (code, pinned),
        (StatusCode::OK, json!({"number": 7, "pinned": true}))
    );
    let fourth = mutate(router, token, "pinIssue", &ids[3]).await;
    assert_eq!(fourth["data"]["pinIssue"], Value::Null);
    assert_eq!(fourth["errors"][0]["type"], "UNPROCESSABLE");
    let (code, _) = stand(router, &pin(8, "pin"), "").await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    let order = async || {
        let page = shown(router, "/demo/hello/issues").await;
        let items: Vec<_> = page.split("<li>").skip(1).collect();
        let of = |pinned: bool| {
            let items = items.iter().filter(|i| i.contains(">pinned<") == pinned);
            let numbers = items.filter_map(|i| i.split_once("\">#")?.1.split_once(' '));
            numbers.map(|(n, _)| n.to_owned()).collect::<Vec<_>>()
        };
        assert!(
            !items[of(true).len()..].concat().contains(">pinned<"),
            "{page}"
        );
        (of(true), of(false))
    };
    let (pinned, others) = order().await;
    assert_eq!(pinned, ["2", "1", "7"]);
    assert_eq!(others, ["15", "14", "12", "8"]);
    // one unpinned makes room for another
    mutate(router, token, "unpinIssue", &ids[1]).await;
    stand(router, &pin(7, "unpin"), "").await;
    mutate(router, token, "pinIssue", &ids[3]).await;
    assert_eq!(order().await.0, ["1", "8"]);

    let refused = async |token: &str, id: &Value| {
        let answer = mutate(router, token, "pinIssue", id).await;
        answer["errors"][0]["type"].clone()
    };
    assert_eq!(refused(token, &json!("I_nope")).await, "NOT_FOUND");
    assert_eq!(refused(token, &ids[4]).await, "NOT_FOUND", "a PR");
    let read_only = &self::token(router, json!({"issues": "read"})).await;
    assert_eq!(refused(read_only, &ids[0]).await, "FORBIDDEN");
    assert_eq!(
        stand(router, &pin(3, "pin"), "").await.0,
        StatusCode::NOT_FOUND
    );
}

/// A squash puts one commit on the base, which does not contain the head;
/// each merge keeps the commit it put there.
async fn squashed(router: &Router) {
    let main = async || {
        let main = read(router, &format!("{REPO}/branches/main")).await;
        main["commit"]["sha"].as_str().unwrap().to_owned()
    };
    let pull = async |n: u64| read(router, &format!("{REPO}/pulls/{n}")).await;
    let (base, before) = (main().await, pull(3).await);
    let merge = |n: u64| format!("repos/demo/hello/pulls/{n}/merge");
    let (code, _) = stand(router, &merge(3), "merge_method=rebase").await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    let (code, merged) = stand(router, &merge(3), "merge_method=squash").await;
    assert_eq!(code, StatusCode::OK, "{merged}");
    assert_eq!(
        merged,
        json!({"number": 3, "state": "closed", "merged": true})
    );
    let squash = main().await;
    let commit = read(router, &format!("{REPO}/git/commits/{squash}")).await;
    assert_eq!(commit["parents"].as_array().unwrap().len(), 1);
    assert_eq!(commit["parents"][0]["sha"], base.as_str());
    let test = before["merge_commit_sha"].as_str().unwrap();
    let test = read(router, &format!("{REPO}/git/commits/{test}")).await;
    assert_eq!(commit["tree"]["sha"], test["tree"]["sha"]);
    let head = before["head"]["sha"].as_str().unwrap();
    let compare = read(router, &format!("{REPO}/compare/{head}...{squash}")).await;
    assert_eq!(compare["status"], "diverged");

    // a PR that does not merge is not squashed, asked as JSON or a form
    let conflict = api("POST", &format!("/_stand/{}", merge(10)), "");
    let (code, _, _) = call(router, conflict, r#"{"merge_method": "squash"}"#).await;
    assert_eq!(code, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(pull(10).await["state"], "open");
    // the base moved later moves not the PR's commit
    let push = "/_stand/repos/demo/hello/branches/main/push";
    let files = json!({"files": {"NEWS": "later"}});
    let (code, _) = send(router, ("POST", push), "", files).await;
    assert_eq!(code, StatusCode::OK);
    assert_ne!(main().await, squash);
    let after = pull(3).await;
    assert_eq!(
        (&after["merged"], &after["merge_commit_sha"]),
        (&json!(true), &json!(squash))
    );
    assert_eq!(after["base"], before["base"], "the base it was opened on");
    assert_eq!(
        (&after["head"]["sha"], &after["changed_files"]),
        (&before["head"]["sha"], &before["changed_files"])
    );
    let again = stand(router, &merge(3), "merge_method=squash").await;
    assert_eq!(again.0, StatusCode::UNPROCESSABLE_ENTITY);
}

/// The default merge puts a merge commit on the base, of the tip before it
/// and the head: the PR's `merge_commit_sha`.
async fn merged_by_a_commit(router: &Router) {
    let main = format!("{REPO}/branches/main");
    let (base, before) = (
        read(router, &main).await,
        read(router, &format!("{REPO}/pulls/9")).await,
    );
    let (code, _) = stand(router, "repos/demo/hello/pulls/9/merge", "").await;
    assert_eq!(code, StatusCode::OK);
    let (tip, after) = (
        read(router, &main).await,
        read(router, &format!("{REPO}/pulls/9")).await,
    );
    let tip = tip["commit"]["sha"].as_str().unwrap();
    assert_ne!(base["commit"]["sha"], tip);
    assert_eq!(
        (&after["merged"], &after["merge_commit_sha"]),
        (&json!(true), &json!(tip))
    );
    let commit = read(router, &format!("{REPO}/git/commits/{tip}")).await;
    let parents = commit["parents"].as_array().unwrap().iter();
    let parents: Vec<&Value> = parents.map(|p| &p["sha"]).collect();
    assert_eq!(parents, [&base["commit"]["sha"], &before["head"]["sha"]]);
}

#[tokio::test]
async fn statuses_and_pinned_issues() {
    let router = &app_router();
    let issues = &token(router, json!({"issues": "write"})).await;
    commit_statuses(router).await;
    opened_issues(router, issues).await;
    pinned_issues(router, issues).await;
    squashed(router).await;
    merged_by_a_commit(&app_router()).await;
}

/// A merge, squashed or not, delivers `pull_request` `closed` of the PR
/// merged, with its merge commit.
#[tokio::test]
async fn a_merge_delivers_pull_request_closed() {
    let hook = Hook::default();
    let url = hook.serve().await;
    let router = fake(&url, Arc::new(ManualClock::new(START)));
    let merges = [("hello", 3, "merge_method=squash"), ("web", 1, "")];
    for (i, (repo, n, form)) in merges.into_iter().enumerate() {
        let pull = format!("repos/demo/{repo}/pulls/{n}");
        let (code, _) = stand(&router, &format!("{pull}/merge"), form).await;
        assert_eq!(code, StatusCode::OK);
        log(&router, i + 1).await;
        let (headers, body) = hook.got.lock().unwrap()[i].clone();
        assert_eq!(headers["x-github-event"], "pull_request");
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            (&sent["action"], &sent["number"]),
            (&json!("closed"), &json!(n))
        );
        let shown = read(&router, &format!("/{pull}")).await;
        let pull = &sent["pull_request"];
        assert_eq!(*pull, shown);
        assert_eq!(pull["merged"], true);
        assert!(pull["merge_commit_sha"].is_string());
    }
}

/// The statuses, the issues opened, the pins and a merge are in the kept
/// state; a fake that keeps one makes no commit of a merge, and refuses a
/// squash.
#[tokio::test]
async fn a_restarted_fake_keeps_statuses_issues_and_pins() {
    let dir = tempfile::tempdir().unwrap();
    let kept = || {
        let repos = demo().with_state_dir(dir.path()).unwrap();
        let installed = Some(installation("http://127.0.0.1:9/github/webhook"));
        router_with_app(repos, None, installed, Arc::new(ManualClock::new(START)))
    };
    let first = kept();
    let token = installation_token(&first, START).await;
    let main = read(&first, &format!("{REPO}/branches/main")).await;
    let sha = main["commit"]["sha"].as_str().unwrap();
    let status = json!({"state": "success", "context": "drift"});
    let path = format!("{REPO}/statuses/{sha}");
    let (code, _) = send(&first, ("POST", &path), &token, status).await;
    assert_eq!(code, StatusCode::CREATED);
    let issue = json!({"title": "Drift", "body": "of roots"});
    let path = format!("{REPO}/issues");
    let (code, _) = send(&first, ("POST", &path), &token, issue).await;
    assert_eq!(code, StatusCode::CREATED);
    for (path, form, code) in [
        ("repos/demo/hello/issues/12/pin", "", 200),
        ("repos/demo/hello/pulls/9/merge", "", 200),
        ("repos/demo/hello/pulls/3/merge", "merge_method=squash", 501),
    ] {
        assert_eq!(stand(&first, path, form).await.0.as_u16(), code, "{path}");
    }
    let seen = async |router: &Router| {
        let mut seen = vec![shown(router, "/demo/hello/issues").await];
        for path in ["issues/12", "pulls/9", &format!("commits/{sha}/status")] {
            seen.push(shown(router, &format!("{REPO}/{path}")).await);
        }
        seen
    };
    let before = seen(&first).await;
    drop(first);
    let second = kept();
    assert_eq!(seen(&second).await, before);
    assert!(
        before[0].contains("#12 Drift</a> <b class=\"pinned\">"),
        "{before:?}"
    );
    for part in ["\"merged\":true", "\"merge_commit_sha\":null"] {
        assert!(before[2].contains(part), "{part}: {before:?}");
    }
    assert!(before[3].contains("\"total_count\":1"), "{before:?}");
}
