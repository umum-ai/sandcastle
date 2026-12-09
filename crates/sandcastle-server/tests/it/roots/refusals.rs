//! Approvals of a root approval id refused where they are given: on a
//! fork's PR, on an issue or another PR than the id's, and on an instance
//! on Google Cloud, where roots do not run yet. Each changes nothing of the
//! id's PR, also after a pass.

use crate::common::roots_world::{Branch, PLATFORM, RootsWorld};

use super::*;

use approvals::{APP, opened, unchanged};

/// The approver on the fake.
const APPROVER: usize = 2;

/// PR #5 of `demo/hello` on the fake: from the fork `demo-fork/hello`.
const FORK_PR: u64 = 5;

/// Issue #1 of `demo/hello` on the fake: no pull request.
const ISSUE: u64 = 1;

#[tokio::test]
async fn roots_approve_on_fork_refused() {
    let (mut w, n) = opened().await;
    let (id, before) = (w.id(n), w.reply(n).await);
    let answer = w
        .comment(
            APPROVER,
            PLATFORM,
            FORK_PR,
            &format!("sandcastle approve {id}"),
        )
        .await;
    assert!(answer.contains("(`fork_pr`)"), "{answer}");
    unchanged(&w, n, &before).await;
}

#[tokio::test]
async fn roots_approve_wrong_basis_refused() {
    let dns = Branch {
        name: "change-dns",
        derived: true,
        files: &[("roots/dns/main.tf", "# dns, changed\n")],
    };
    let mut w = RootsWorld::new(&[APP, dns], false).await;
    let n = w.open(APP.name).await;
    let other = w.open("change-dns").await;
    let (id, before) = (w.id(n), w.reply(n).await);
    let (other_id, other_before) = (w.id(other), w.reply(other).await);
    let command = format!("sandcastle approve {id}");
    for on in [ISSUE, other] {
        let answer = w.comment(APPROVER, PLATFORM, on, &command).await;
        assert!(answer.contains("(`wrong_basis`)"), "#{on}: {answer}");
        assert!(answer.contains(&format!("{PLATFORM}#{n}")), "{answer}");
    }
    unchanged(&w, n, &before).await;
    assert_eq!(w.id(other), other_id);
    assert_eq!(w.record(other).approved, None);
    assert_eq!(w.reply(other).await, other_before);
}

#[tokio::test]
async fn roots_refused_on_gcp() {
    let mut w = RootsWorld::new(&[APP], true).await;
    let n = w.open(APP.name).await;
    let (id, before) = (w.id(n), w.reply(n).await);
    let record = serde_json::to_value(w.record(n)).unwrap();
    let answer = w
        .comment(APPROVER, PLATFORM, n, &format!("sandcastle approve {id}"))
        .await;
    assert!(answer.contains("(`roots_unsupported`)"), "{answer}");
    assert!(
        answer.contains("do not run on Google Cloud yet"),
        "{answer}"
    );
    let (status, refused) = w.rest_approve(APPROVER, &id).await;
    assert_eq!(
        (status, &refused["code"]),
        (501, &json!("roots_unsupported"))
    );
    unchanged(&w, n, &before).await;
    assert_eq!(serde_json::to_value(w.record(n)).unwrap(), record);
}
