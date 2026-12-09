//! Plan sets made void (PRD §14, docs/roots.md): a push to the PR, or its
//! base branch moved, voids its approval and every set of it; an apply of
//! such a set is refused, and one admitted before the PR moved is started
//! by no pass, which reads the PR's live head and base first.

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use tokio::task::JoinHandle;

use applying::{
    applied, applies, apply_by_comment, apply_start, nothing_applied, planned, rest_apply,
    run_apply,
};
use planning::{APPROVER, NET_DNS};

/// An apply of `set` on PR `n` by comment and over REST is refused
/// `void_plan_set`, and nothing is applied.
async fn refused_void(w: &mut RootsWorld, n: u64, set: &str, plans: &FakePlans) {
    let before = w.reply(n).await;
    let answer = apply_by_comment(w, APPROVER, n, set).await;
    assert!(answer.contains("(`void_plan_set`)"), "{answer}");
    let (status, refused) = rest_apply(w, APPROVER, set).await;
    assert_eq!((status, &refused["code"]), (409, &json!("void_plan_set")));
    nothing_applied(w, n, &before, plans).await;
}

#[tokio::test]
async fn apply_of_set_voided_by_push_refused() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    w.push_delivered(n).await;
    let body = w.reply(n).await;
    assert!(body.contains(&format!("~~`{set}`~~")), "{body}");
    refused_void(&mut w, n, &set, &plans).await;
}

/// Moves `main` on, delivering nothing: its new SHA.
async fn move_base(w: &RootsWorld) -> String {
    w.push("main", &[("README.md", "the base moved on\n")])
        .await
}

#[tokio::test]
async fn apply_of_set_voided_by_moved_base_refused() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let old = w.id(n);
    let base = move_base(&w).await;
    // the next pass finds it: the selection taken again on the new base
    w.pass().await;
    let pr = w.record(n);
    let new = pr.approval.clone().unwrap();
    assert_ne!(new, old);
    assert_eq!(pr.base_sha, base);
    assert_eq!(pr.void_sets, std::slice::from_ref(&set));
    let body = w.reply(n).await;
    for shown in [
        format!("~~`{set}`~~"),
        format!("~~`{old}`~~"),
        format!("approval under the id `{new}`"),
    ] {
        assert!(body.contains(&shown), "{shown}: {body}");
    }
    assert!(!body.contains("Plan set `"), "{body}");
    refused_void(&mut w, n, &set, &plans).await;

    // moved once every root is applied, before the pass that publishes it:
    // found all the same, the applied roots `applied_unmerged`
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let old = w.id(n);
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    move_base(&w).await;
    w.pass().await;
    let new = w.id(n);
    assert_ne!(new, old);
    assert_eq!(w.record(n).void_sets, std::slice::from_ref(&set));
    assert_eq!(w.record(n).unmerged.len(), 2);
    let body = w.reply(n).await;
    assert!(body.contains(&format!("~~`{set}`~~")), "{body}");
    assert!(
        body.contains(&format!("approval under the id `{new}`")),
        "{body}"
    );
    let done = plans.applies().len();
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains("(`void_plan_set`)"), "{answer}");
    let (status, refused) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!((status, &refused["code"]), (409, &json!("void_plan_set")));
    w.pass().await;
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(plans.applies().len(), done);
}

#[tokio::test]
async fn admitted_apply_of_moved_pr_applies_nothing() {
    // a push whose delivery has not come yet: nothing starts, nothing is
    // published under the old head
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let before = w.reply(n).await;
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(!answer.contains("(`"), "{answer}");
    w.push(NET_DNS.name, &[("roots/dns/more.tf", "# more\n")])
        .await;
    for _ in 0..2 {
        w.pass().await;
    }
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());
    assert_eq!(w.reply(n).await, before);

    // a push while the pass mints the run's token: nothing starts
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    // the PR's installation is the fake's first
    w.gate.arm("POST", "/app/installations/1/access_tokens");
    let pass = {
        let ops = w.f.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    w.gate.reached.notified().await;
    let pushed = w
        .push(NET_DNS.name, &[("roots/dns/more.tf", "# more\n")])
        .await;
    w.gate.release.notify_one();
    pass.await.unwrap();
    let minted = super::tokens::minted(&w).await;
    let last = &minted.last().unwrap()["permissions"];
    assert_eq!(last, &json!({"contents": "read"}), "{minted:?}");
    w.pass().await;
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());
    let body = w.reply(n).await;
    assert!(
        !body.contains("applied") && !body.contains(&pushed[..12]),
        "{body}"
    );

    // a push while the pass reads the base branch, after the token: the
    // head read again after it, nothing starts
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    pushed_during_branch_read(&w, NET_DNS.name, "roots/dns/more.tf").await;
    w.pass().await;
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());

    // a moved base: the set shown void with the new id
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let old = w.id(n);
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    move_base(&w).await;
    w.pass().await;
    w.pass().await;
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());
    let new = w.id(n);
    assert_ne!(new, old);
    let body = w.reply(n).await;
    assert!(body.contains(&format!("~~`{set}`~~")), "{body}");
    assert!(
        body.contains(&format!("approval under the id `{new}`")),
        "{body}"
    );

    // a base moved while the pass reads the PR after its base branch: the
    // PR's base commit is not the branch's read, nothing starts
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let old = w.id(n);
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    base_moved_during_pr_read(&w, n).await;
    w.pass().await;
    assert!(applies(&w).is_empty());
    assert!(plans.applies().is_empty());
    voided_by_new_id(&w, n, &set, &old).await;
}

/// PR `n`'s approval is no longer `old`, its set `set` shown void with the
/// new id.
pub async fn voided_by_new_id(w: &RootsWorld, n: u64, set: &str, old: &str) {
    let new = w.id(n);
    assert_ne!(new, old);
    assert_eq!(w.record(n).void_sets, [set.to_owned()]);
    let body = w.reply(n).await;
    assert!(body.contains(&format!("~~`{set}`~~")), "{body}");
    assert!(
        body.contains(&format!("approval under the id `{new}`")),
        "{body}"
    );
}

/// Runs a pass held at its read of the base branch after it minted the
/// run's token, pushes `file` to the PR's `branch` (delivering nothing)
/// while held, and lets it go: it started nothing.
pub async fn pushed_during_branch_read(w: &RootsWorld, branch: &str, file: &str) {
    let pass = held_pass(w, None).await;
    w.push(branch, &[(file, "# more\n")]).await;
    started_nothing(w, pass).await;
}

/// Runs a pass held at its read of PR `n` after the base branch, after it
/// minted the run's token, moves `main` on (delivering nothing) while held,
/// so that the PR's `base.sha` answers the new commit the branch read
/// missed, and lets it go: it started nothing.
pub async fn base_moved_during_pr_read(w: &RootsWorld, n: u64) {
    let pass = held_pass(w, Some(n)).await;
    move_base(w).await;
    started_nothing(w, pass).await;
}

/// A pass held at its read of the base branch after it minted the run's
/// token, or with `pr` at its read of that PR after the branch.
async fn held_pass(w: &RootsWorld, pr: Option<u64>) -> JoinHandle<Vec<String>> {
    // the PR's installation is the fake's first
    w.gate.arm("POST", "/app/installations/1/access_tokens");
    let pass = {
        let ops = w.f.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    w.gate.reached.notified().await;
    let then = std::iter::once(format!("/repos/{PLATFORM}/branches/main"));
    for path in then.chain(pr.map(|n| format!("/repos/{PLATFORM}/pulls/{n}"))) {
        w.gate.arm("GET", &path);
        w.gate.release.notify_one();
        w.gate.reached.notified().await;
    }
    pass
}

/// Lets the held `pass` go: it started nothing.
async fn started_nothing(w: &RootsWorld, pass: JoinHandle<Vec<String>>) {
    w.gate.release.notify_one();
    let done = pass.await.unwrap();
    assert!(!done.iter().any(|l| l.contains("started")), "{done:#?}");
}
