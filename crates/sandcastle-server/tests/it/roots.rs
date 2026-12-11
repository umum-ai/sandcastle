//! A pull request's long-lived roots (PRD §14, docs/roots.md) on the real
//! router and core: signed `pull_request` deliveries to the webhook, the
//! in-memory Store, the clock the test moves, the GitHub double (its PRs'
//! files the difference of their head's tree from their base's) and the
//! comments double. The roots of `demo/infra`: `app` (`roots/app`,
//! following `network`), `dns` (`roots/dns`, no patterns) and `network`
//! (`roots/network`, and the shared module `modules/shared/**` outside it).

use crate::common;

use std::sync::Arc;

use common::{CONFIG, Harness, Tree, WEBHOOK_SECRET, send, sha};
use sandcastle_core::{
    basis::Basis,
    providers::IssueComment,
    replies::marker,
    roots::{RootPr, approval_id, reply_id},
};
use serde_json::{Value, json};

mod admission;
mod again;
mod apply;
mod apply_faults;
mod apply_once;
mod apply_void;
mod applying;
mod approvals;
mod config;
mod dependents;
mod drift;
mod drift_lost;
mod drift_plan;
mod failed;
mod fake;
mod flow;
mod flow_drift;
mod flow_merged;
mod flow_outcomes;
mod flow_waits;
mod flow_world;
mod holding;
mod last_edit;
mod lock;
mod merge_advance;
mod merges;
mod moved_base;
mod moves;
mod overlaps;
mod plan;
mod planning;
mod pushes;
mod recovery;
mod refusals;
mod replaced;
mod stale;
mod status;
mod store_faults;
mod store_faults_apply;
mod store_faults_drift;
mod store_faults_lease;
mod store_faults_plan;
mod tokens;
mod unlock;
mod void_sets;

const REPO: &str = "demo/infra";

/// The config's roots, `app` before `network` though it follows it.
const ROOTS: &str = "roots:
  - {name: app, repo: demo/infra, path: roots/app, depends_on: [network]}
  - {name: dns, repo: demo/infra, path: roots/dns}
  - {name: network, repo: demo/infra, path: roots/network, include: ['modules/shared/**']}
";

/// The harness's config with [`ROOTS`].
fn with_roots() -> String {
    format!("{CONFIG}{ROOTS}")
}

/// The harness on `config`, `demo/infra`'s `main` holding a file in each
/// root's directory and the shared module.
fn harness_on(config: &str) -> Harness {
    let h = Harness::with_config("test", Arc::default(), config);
    let mut tree = h.github.tree(&h.github.branch(REPO, "main"));
    for path in [
        "roots/app/main.tf",
        "roots/dns/main.tf",
        "roots/network/main.tf",
        "modules/shared/vpc.tf",
        "roots/app/old.tf",
    ] {
        tree.insert(path.into(), (format!("# {path}\n"), false));
    }
    h.github
        .set_commit(REPO, "main", &sha("infra-roots-main"), tree);
    h
}

fn harness() -> Harness {
    harness_on(&with_roots())
}

/// `main`'s tree of `demo/infra` with `edits`: a path and its new text, or
/// `None` to remove it.
fn changed(h: &Harness, edits: &[(&str, Option<&str>)]) -> Tree {
    let mut tree = h.github.tree(&h.github.branch(REPO, "main"));
    for (path, text) in edits {
        match text {
            Some(text) => tree.insert((*path).into(), ((*text).into(), false)),
            None => tree.remove(*path),
        };
    }
    tree
}

/// Pushes the head `k` of PR `n` (its branch `pr-n`): `main` with `edits`;
/// the first push opens the PR. Its SHA.
fn push(h: &Harness, n: u64, k: u32, edits: &[(&str, Option<&str>)]) -> String {
    let (branch, head) = (format!("pr-{n}"), sha(&format!("pr-{n}-{k}")));
    h.github.set_commit(REPO, &branch, &head, changed(h, edits));
    if k == 1 {
        h.github.set_pull_from(REPO, n, &branch);
    }
    head
}

/// A `pull_request` delivery of `action` of PR `n` at `head`, in GitHub's
/// shape.
fn event(action: &str, n: u64, head: &str) -> Value {
    let user = json!({"login": "demo-agent", "id": 1, "type": "User"});
    json!({
        "action": action,
        "number": n,
        "pull_request": {
            "number": n,
            "head": {"sha": head, "ref": format!("pr-{n}")},
            "base": {"ref": "main"},
            "user": user,
        },
        "repository": {"full_name": REPO, "name": "infra"},
        "sender": user,
        "installation": {"id": 1},
    })
}

/// Delivers `event` signed, as GitHub does: the status.
async fn deliver(h: &Harness, event: &Value) -> u16 {
    let body = serde_json::to_vec(event).unwrap();
    let signed = sandcastle_core::webhook::signature(WEBHOOK_SECRET.as_bytes(), &body);
    let request = axum::http::Request::post(sandcastle_server::WEBHOOK_PATH)
        .header("content-type", "application/json")
        .header("x-github-event", "pull_request")
        .header("x-hub-signature-256", signed)
        .body(axum::body::Body::from(body))
        .unwrap();
    send(h.router.clone(), request).await.0
}

fn basis(n: u64) -> Basis {
    Basis {
        repo: REPO.into(),
        number: n,
    }
}

/// The comments on PR `n`: every one is the roots reply.
fn comments(h: &Harness, n: u64) -> Vec<IssueComment> {
    let all = h.comments.on(REPO, n);
    let ours = marker(&reply_id(&basis(n)));
    assert!(all.iter().all(|c| c.body.ends_with(&ours)), "{all:#?}");
    all
}

/// The one comment on PR `n`, its roots reply.
fn reply(h: &Harness, n: u64) -> String {
    let all = comments(h, n);
    let [one] = all.as_slice() else {
        panic!("{all:#?}")
    };
    one.body.clone()
}

/// PR `n`'s record.
fn record(h: &Harness, n: u64) -> Option<RootPr> {
    sandcastle_core::roots::read(&*h.store, &basis(n))
        .unwrap()
        .map(|(_, pr)| pr)
}

/// The approval id of PR `n` at `head` onto `main` now, of its record's
/// selection.
fn id(h: &Harness, n: u64, head: &str) -> String {
    let selection = record(h, n).unwrap().selection;
    let main = h.github.branch(REPO, "main");
    approval_id(&format!("{REPO}#{n}"), head, &main, selection)
}

/// The roots a reply lists, in order.
fn listed(body: &str) -> Vec<String> {
    body.lines()
        .filter_map(|l| l.split_once(". `"))
        .filter(|(n, _)| n.bytes().all(|b| b.is_ascii_digit()))
        .map(|(_, r)| r.trim_end_matches('`').to_owned())
        .collect()
}

/// Asserts PR `n` at `head` selects `roots`: its record, and its one reply
/// listing them in that order, waiting for approval under the id bound to
/// that head and the base.
fn selects(h: &Harness, n: u64, head: &str, roots: &[&str]) -> String {
    let pr = record(h, n).unwrap();
    let id = id(h, n, head);
    assert_eq!(
        (pr.head.as_str(), &pr.roots, pr.approval.as_deref()),
        (
            head,
            &roots.iter().map(|r| (*r).to_owned()).collect(),
            Some(id.as_str())
        ),
    );
    let body = reply(h, n);
    assert_eq!(listed(&body), roots, "{body}");
    assert!(
        body.contains(&format!(
            "Waiting for an approver's approval under the id `{id}`"
        )),
        "{body}"
    );
    id
}

/// A PR changing a path under a root's directory, or matching one of its
/// patterns, gets one reply listing the roots it selects in `depends_on`
/// order, waiting under an id bound to its head and base: a root without
/// patterns by its directory alone; a root whose only match is a file
/// renamed out of its directory; a PR changing only the upstream `network`
/// lists it and not `app`, which follows it.
#[tokio::test]
async fn roots_pr_selection() {
    let h = harness();
    // the shared module outside network's directory, and app's directory
    let head = push(
        &h,
        1,
        1,
        &[
            ("modules/shared/vpc.tf", Some("# v2\n")),
            ("roots/app/main.tf", Some("# v2\n")),
        ],
    );
    assert_eq!(deliver(&h, &event("opened", 1, &head)).await, 202);
    selects(&h, 1, &head, &["network", "app"]);
    let body = reply(&h, 1);
    assert!(body.contains("onto `main`"), "{body}");

    // dns has no patterns: its directory alone; roots/dnsx is not under it
    let head = push(
        &h,
        2,
        1,
        &[
            ("roots/dns/zone.tf", Some("# zone\n")),
            ("roots/dnsx/a", Some("a")),
        ],
    );
    assert_eq!(deliver(&h, &event("opened", 2, &head)).await, 202);
    selects(&h, 2, &head, &["dns"]);

    // app's file renamed out of its directory: only its old path is app's
    let head = push(
        &h,
        3,
        1,
        &[
            ("roots/app/old.tf", None),
            ("elsewhere/old.tf", Some("# roots/app/old.tf\n")),
        ],
    );
    assert_eq!(deliver(&h, &event("opened", 3, &head)).await, 202);
    selects(&h, 3, &head, &["app"]);

    // only the upstream root: not the roots that follow it
    let head = push(&h, 4, 1, &[("roots/network/main.tf", Some("# v2\n"))]);
    assert_eq!(deliver(&h, &event("opened", 4, &head)).await, 202);
    selects(&h, 4, &head, &["network"]);
}

/// A PR changing more files than GitHub lists (3,000) selects every root
/// of its repository, though none of the files listed is a root's, and
/// its reply says why.
#[tokio::test]
async fn roots_pr_selection_cut_at_githubs_limit_selects_every_root() {
    let h = harness();
    let names: Vec<String> = (0..3001).map(|i| format!("docs/{i:04}.md")).collect();
    let edits: Vec<(&str, Option<&str>)> = names.iter().map(|n| (n.as_str(), Some("x"))).collect();
    let head = push(&h, 5, 1, &edits);
    assert_eq!(deliver(&h, &event("opened", 5, &head)).await, 202);
    selects(&h, 5, &head, &["dns", "network", "app"]);
    assert!(record(&h, 5).unwrap().cut);
    let body = reply(&h, 5);
    assert!(
        body.contains("GitHub lists at most 3000 of a pull request's files, fewer than this one changes: every root of `demo/infra` is selected"),
        "{body}"
    );
}

/// A PR changing no root's paths gets no comment and no approval id.
#[tokio::test]
async fn roots_pr_no_roots() {
    let h = harness();
    let head = push(
        &h,
        6,
        1,
        &[("README.md", Some("new\n")), ("roots/applied", Some("x"))],
    );
    assert_eq!(deliver(&h, &event("opened", 6, &head)).await, 204);
    assert_eq!(h.comments.on(REPO, 6), []);
    let pr = record(&h, 6).unwrap();
    assert_eq!((pr.roots.len(), pr.approval, pr.replied), (0, None, false));
    let pass = sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(h.comments.on(REPO, 6), [], "{pass:?}");
}

/// A fork's PR changing a root's paths is answered `fork_pr`, as commands
/// on fork PRs are, with no approval id; one changing none gets nothing.
#[tokio::test]
async fn roots_fork_pr() {
    let h = harness();
    let head = sha("fork-head");
    let tree = changed(&h, &[("roots/dns/main.tf", Some("# from a fork\n"))]);
    h.github.set_commit("demo-fork/infra", "patch", &head, tree);
    h.github.set_pull(REPO, 7, &head, true);
    assert_eq!(deliver(&h, &event("opened", 7, &head)).await, 202);
    let pr = record(&h, 7).unwrap();
    assert_eq!((pr.fork, pr.approval), (true, None));
    let body = reply(&h, 7);
    assert!(
        body.contains(
            "demo/infra#7 is a pull request from a fork: its roots are not planned (`fork_pr`)"
        ),
        "{body}"
    );
    assert!(!body.contains("approval"), "{body}");

    let other = sha("fork-other");
    h.github.set_commit(
        "demo-fork/infra",
        "other",
        &other,
        changed(&h, &[("README.md", Some("x"))]),
    );
    h.github.set_pull(REPO, 8, &other, true);
    assert_eq!(deliver(&h, &event("opened", 8, &other)).await, 204);
    assert_eq!(h.comments.on(REPO, 8), []);
}
