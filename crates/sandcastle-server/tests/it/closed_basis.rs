//! `down` when the basis closes (PRD §7.5), through the entry `sandcastle
//! reconcile` calls, with the GitHub double's issue and PR states: a pass
//! queues one `down` per create of a live staging whose basis is closed (a
//! merged PR included; a create still converging is superseded by it), none
//! for an open basis, a staging in `needs_attention` or a create whose
//! automatic `down` failed; a read that
//! fails or goes unanswered skips only that staging; a read overtaken by a
//! newer command admits nothing. No comment is written for that `down`.

use crate::common;

use common::{Harness, block};
use sandcastle_core::staging::{ResultBlock, Status};
use serde_json::json;

const REPO: &str = "demo/hello";

/// The harness with the open issues 1 to 3 of [`REPO`] and its open PR #4.
fn harness() -> Harness {
    let h = Harness::new();
    for number in 1..=3 {
        h.github
            .issues
            .lock()
            .unwrap()
            .insert((REPO.into(), number));
    }
    h.github.set_branch(REPO, "pr", &common::sha("pr"));
    h.github.set_pull_from(REPO, 4, "pr");
    h
}

/// A pass through the entry `sandcastle reconcile` calls.
async fn pass(h: &Harness) {
    sandcastle_server::reconcile(&h.ops).await;
}

/// `name` created over MCP bound to issue or PR `number` of [`REPO`]: its
/// seq.
async fn admit(h: &Harness, name: &str, number: u64, id: &str) -> u64 {
    let basis = format!("{REPO}#{number}");
    let create = json!({"name": name, "basis": basis, "request_id": id});
    let handle = h.call("create_staging", create).await.unwrap();
    handle["seq"].as_u64().unwrap()
}

/// The same, run to its end.
async fn bound(h: &Harness, name: &str, number: u64, id: &str) -> ResultBlock {
    let seq = admit(h, name, number, id).await;
    h.run(name, seq).await
}

async fn now(h: &Harness, name: &str) -> (u64, Status) {
    let result = block(h.get(name).await.unwrap());
    (result.seq, result.status)
}

#[tokio::test]
async fn a_pass_downs_a_staging_on_a_closed_issue_or_merged_pr_and_leaves_an_open_one() {
    let h = harness();
    for (name, number) in [("one", 1), ("two", 2), ("pr", 4)] {
        assert_eq!(bound(&h, name, number, name).await.status, Status::Ready);
    }
    let comments = h.comments.on(REPO, 1).len();
    h.github.close_issue(REPO, 1, true);
    h.github.set_pull_state(REPO, 4, "merged");
    pass(&h).await;

    assert_eq!(now(&h, "one").await, (2, Status::Converging));
    assert_eq!(now(&h, "pr").await, (2, Status::Converging));
    assert_eq!(now(&h, "two").await, (1, Status::Ready));
    for name in ["one", "pr"] {
        assert_eq!(h.run(name, 2).await.status, Status::Destroyed);
    }
    let list = h
        .call("list_stagings", json!({}))
        .await
        .unwrap()
        .to_string();
    assert!(
        list.contains("\"two\"") && !list.contains("\"one\""),
        "{list}"
    );
    h.ops.publish().await;
    // the `down` writes no comment of its own on the basis
    assert_eq!(h.comments.on(REPO, 1).len(), comments);

    // reopened: the destroyed staging stays destroyed, a new create lives on
    h.github.close_issue(REPO, 1, false);
    pass(&h).await;
    assert_eq!(now(&h, "one").await, (2, Status::Destroyed));
    assert_eq!(bound(&h, "one", 1, "again").await.status, Status::Ready);
    pass(&h).await;
    assert_eq!(now(&h, "one").await, (3, Status::Ready));
}

#[tokio::test]
async fn a_failed_down_is_not_queued_again_and_needs_attention_is_skipped() {
    let h = harness();
    bound(&h, "one", 1, "c1").await;
    h.docker.load("sidecar", "");
    h.docker
        .run("stray-one", "one", "test", "sidecar", "x", "sidecar");
    h.docker
        .run("stray-two", "two", "test", "sidecar", "x", "sidecar");
    assert_eq!(
        bound(&h, "two", 2, "c2").await.status,
        Status::NeedsAttention
    );
    h.github.close_issue(REPO, 1, true);
    h.github.close_issue(REPO, 2, true);
    pass(&h).await;
    assert_eq!(h.run("one", 2).await.status, Status::Failed);
    let starts = h.executor.starts().len();
    pass(&h).await;
    pass(&h).await;
    assert_eq!(h.executor.starts().len(), starts);
    assert_eq!(now(&h, "one").await, (2, Status::Failed));
    assert_eq!(now(&h, "two").await, (1, Status::NeedsAttention));
}

#[tokio::test]
async fn a_failed_or_unanswered_read_skips_only_its_staging() {
    let h = harness();
    for (name, number) in [("aa", 1), ("bb", 2), ("cc", 3)] {
        bound(&h, name, number, name).await;
    }
    h.github.close_issue(REPO, 1, true);
    h.github.close_issue(REPO, 2, true);
    h.github
        .issue_fails
        .lock()
        .unwrap()
        .insert((REPO.into(), 1));
    pass(&h).await;
    assert_eq!(now(&h, "aa").await, (1, Status::Ready));
    assert_eq!(now(&h, "bb").await, (2, Status::Converging));

    h.github.issue_fails.lock().unwrap().clear();
    h.github.close_issue(REPO, 3, true);
    let held = h.github.gates.hold("issue", &format!("{REPO}#1"));
    tokio::join!(pass(&h), async {
        h.github.gates.entered.notified().await;
        h.clock.until_sleeping(1).await;
        h.advance(10);
    });
    drop(held);
    assert_eq!(now(&h, "aa").await, (1, Status::Ready));
    assert_eq!(now(&h, "cc").await, (2, Status::Converging));
}

#[tokio::test]
async fn a_held_read_overtaken_by_a_rebind_or_an_update_admits_no_down() {
    let h = harness();
    bound(&h, "one", 1, "c1").await;
    h.github.close_issue(REPO, 1, true);
    // Held across an overlapping pass's down, the destroy it ran and a
    // rebind to issue 2 whose build failed (`failed` may take a `down`).
    // The runs in between move the clock less than the read's 10 s.
    let held = h.github.gates.hold("issue", &format!("{REPO}#1"));
    tokio::join!(pass(&h), async {
        h.github.gates.entered.notified().await;
        pass(&h).await;
        assert_eq!(h.run("one", 2).await.status, Status::Destroyed);
        *h.builder.fail.lock().unwrap() = Some("no".into());
        assert_eq!(bound(&h, "one", 2, "c2").await.status, Status::Failed);
        held.send(()).unwrap();
    });
    assert_eq!(now(&h, "one").await, (3, Status::Failed));
    *h.builder.fail.lock().unwrap() = None;
    assert_eq!(bound(&h, "one", 2, "c3").await.status, Status::Ready);

    // held across a reopen and an update of the same live name (its builds
    // reused: only its apply moves the clock)
    h.github.close_issue(REPO, 2, true);
    let held = h.github.gates.hold("issue", &format!("{REPO}#2"));
    tokio::join!(pass(&h), async {
        h.github.gates.entered.notified().await;
        h.github.close_issue(REPO, 2, false);
        assert_eq!(bound(&h, "one", 2, "c4").await.status, Status::Ready);
        // closed again: the held read answers closed, for the older seq
        h.github.close_issue(REPO, 2, true);
        held.send(()).unwrap();
    });
    assert_eq!(now(&h, "one").await, (5, Status::Ready));
    // one down in all: the overlapping pass's, for the original create
    let starts = h.executor.starts();
    assert_eq!(starts.iter().filter(|s| s.1 == 2).count(), 1, "{starts:?}");
}

#[tokio::test]
async fn a_create_still_converging_is_superseded_by_the_down_of_the_next_pass() {
    let h = harness();
    assert_eq!(admit(&h, "one", 1, "c1").await, 1);
    h.github.close_issue(REPO, 1, true);
    pass(&h).await;
    assert_eq!(now(&h, "one").await, (2, Status::Converging));
    // the seq-1 execution, still running, hands over to the down
    let result = h.run("one", 1).await;
    assert_eq!((result.seq, result.status), (2, Status::Destroyed));
    let first = block(h.wait("one", 1, 0).await.unwrap());
    assert_eq!(
        (first.status, first.superseded_by),
        (Status::Superseded, Some(2))
    );
    pass(&h).await;
    assert_eq!(now(&h, "one").await, (2, Status::Destroyed));
    assert_eq!(h.executor.starts(), [("one".into(), 1)]);
}
