//! A failed apply and an interrupted one (PRD §14, docs/roots.md): a root
//! whose apply failed shows its failure, and its set applies no more; an
//! apply run the `Executor` reports dead is started again by no pass, its
//! roots without an outcome waiting for an approver; an apply admitted once
//! starts one run.

use crate::common::{
    root_plans::FakePlans,
    roots_world::{Branch, PLATFORM, RootsWorld},
};

use super::*;

use applying::{
    applied, applies, apply_by_comment, apply_link, apply_start, planned, rest_apply, run_apply,
    shows,
};
use planning::{APPROVER, NET_DNS, opened, published, starts};

/// A branch changing `dns`, `network` and `app`, which follows `network`.
const ALL: Branch = Branch {
    name: "change-all",
    base: "main",
    files: &[
        ("roots/dns/main.tf", "# dns, changed\n"),
        ("roots/network/main.tf", "# network, changed\n"),
        ("roots/app/main.tf", "# app, changed\n"),
    ],
};

#[tokio::test]
async fn failed_apply_shows_failure() {
    let mut w = RootsWorld::new(&[ALL], false).await;
    let plans = FakePlans::new();
    plans
        .apply_fails
        .lock()
        .unwrap()
        .push("roots/network".into());
    let (n, set) = planned(&mut w, ALL.name, &plans).await;
    let body = applied(&mut w, n, &set, &plans).await;
    assert!(shows(&body, "dns", "applied"), "{body}");
    assert!(shows(&body, "network", "**apply failed**"), "{body}");
    let full = opened(&w, &apply_link(&body, "network")).await;
    assert!(
        full.contains("tofu apply failed") || full.contains("apply failed"),
        "{full}"
    );
    assert!(full.contains("roots/network"), "{full}");
    // app, following network, waits over further passes
    for _ in 0..2 {
        w.pass().await;
    }
    assert_eq!(starts(&w).len(), 1);
    let body = w.reply(n).await;
    assert!(
        body.contains("`app`: waits for the apply of `network`"),
        "{body}"
    );
    // the same set again: refused, no new apply
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains("(`plan_set_applied`)"), "{answer}");
    let (status, refused) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!(
        (status, &refused["code"]),
        (409, &json!("plan_set_applied"))
    );
    w.pass().await;
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(plans.applies().len(), 2);
}

/// Whether the reply `body` shows `root`'s apply interrupted, waiting for an
/// approver.
fn interrupted(body: &str, root: &str) -> bool {
    shows(
        body,
        root,
        "**apply interrupted**: it waits for an approver",
    )
}

#[tokio::test]
async fn interrupted_apply_waits_for_approver() {
    // dead before its first root
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    let start = apply_start(&w, &set);
    // alive, it is never reported interrupted
    let body = published(&w, n).await;
    assert!(
        shows(&body, "dns", "applying") && !body.contains("interrupted"),
        "{body}"
    );
    w.h.executor.kill(&start.id);
    let body = published(&w, n).await;
    assert!(
        interrupted(&body, "dns") && interrupted(&body, "network"),
        "{body}"
    );
    assert!(body.contains("wait for an approver"), "{body}");
    for _ in 0..2 {
        w.pass().await;
    }
    assert_eq!(applies(&w).len(), 1);
    assert!(plans.applies().is_empty());
    // its run, started late, takes nothing
    assert!(!run_apply(&w, &start, &plans).await);
    assert!(plans.applies().is_empty());

    // dead midway through its first root
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    let start = apply_start(&w, &set);
    let release = plans.hold();
    let running = {
        let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
        tokio::spawn(async move { run.apply(&start.run).await })
    };
    plans.held.notified().await;
    let body = published(&w, n).await;
    assert!(
        shows(&body, "dns", "applying") && !body.contains("interrupted"),
        "{body}"
    );
    w.h.executor.kill(&start.id);
    drop(release);
    running.abort();
    let body = published(&w, n).await;
    assert!(
        interrupted(&body, "dns") && interrupted(&body, "network"),
        "{body}"
    );
    w.pass().await;
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(plans.applies().len(), 1);

    // dead between its two roots: the first stays applied
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    let start = apply_start(&w, &set);
    let reached = w.h.faults.arm("between-root-applies");
    let running = {
        let run = w.f.root_run(&w.h, &start, PLATFORM, &plans);
        let set = start.run.clone();
        tokio::spawn(async move { run.apply(&set).await })
    };
    reached.await.unwrap();
    let body = published(&w, n).await;
    assert!(
        shows(&body, "dns", "applied") && !body.contains("interrupted"),
        "{body}"
    );
    w.h.executor.kill(&start.id);
    running.abort();
    let body = published(&w, n).await;
    assert!(shows(&body, "dns", "applied"), "{body}");
    assert!(interrupted(&body, "network"), "{body}");
    for _ in 0..2 {
        w.pass().await;
    }
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(plans.applies().len(), 1);
}

#[tokio::test]
async fn apply_admitted_once_runs_once() {
    let mut w = RootsWorld::new(&[NET_DNS], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    // admitted, its answer lost: the command retried answers the same
    let (status, first) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!(status, 200, "{first}");
    let (status, again) = rest_apply(&w, APPROVER, &set).await;
    assert_eq!((status, &again), (200, &first));
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains(&set) && !answer.contains("(`"), "{answer}");
    // passes competing, of this process and of another
    let other = w.f.ops.clone();
    let (a, b) = tokio::join!(w.pass(), sandcastle_server::reconcile(&other));
    let started = (a.iter().chain(&b)).filter(|l| l.contains("started the apply run"));
    assert_eq!(started.count(), 1, "{a:#?} {b:#?}");
    assert_eq!(applies(&w).len(), 1);
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    let body = published(&w, n).await;
    assert!(
        shows(&body, "dns", "applied") && shows(&body, "network", "applied"),
        "{body}"
    );
    for _ in 0..2 {
        w.pass().await;
    }
    assert_eq!(applies(&w).len(), 1);
    assert_eq!(plans.applies().len(), 2);
    let answer = apply_by_comment(&mut w, APPROVER, n, &set).await;
    assert!(answer.contains("(`plan_set_applied`)"), "{answer}");
}
