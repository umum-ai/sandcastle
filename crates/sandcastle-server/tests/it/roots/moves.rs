//! A PR that moved under its approval: a base moved before it, a head
//! pushed whose delivery has not come, a push delivered while its merge
//! commit waits. None gets a merge commit under the old id.

use crate::common::roots_world::{Branch, PLATFORM, RootsWorld};

use super::*;

use approvals::APP;

/// The approver on the fake.
const APPROVER: usize = 2;

/// Approves PR `n`'s current id by comment: the id.
async fn approve(w: &mut RootsWorld, n: u64) -> String {
    let id = w.id(n);
    let command = format!("sandcastle approve {id}");
    let answer = w.comment(APPROVER, PLATFORM, n, &command).await;
    assert!(answer.contains(&id) && !answer.contains("(`"), "{answer}");
    id
}

#[tokio::test]
async fn roots_approve_after_base_moved_makes_nothing() {
    // `main`, then a commit changing `dns`, then each PR's own commit: one
    // changing `app` too, one only a file of no root
    let dns = Branch {
        name: "dns-change",
        base: "main",
        files: &[("roots/dns/main.tf", "# dns, changed\n")],
    };
    let both = Branch {
        name: "app-and-dns",
        base: "dns-change",
        files: &[("roots/app/main.tf", "# app, changed\n")],
    };
    let follow = Branch {
        name: "dns-and-notes",
        base: "dns-change",
        files: &[("NOTES.md", "after the dns change\n")],
    };
    let mut w = RootsWorld::new(&[dns, both, follow], false).await;
    let (n, m) = (w.open("app-and-dns").await, w.open("dns-and-notes").await);
    assert_eq!(w.record(n).roots, ["dns", "app"]);
    assert_eq!(w.record(m).roots, ["dns"]);
    let head = w.record(n).head;
    // the base fast-forwards to the PRs' shared commit changing `dns`; no
    // delivery tells it
    let before = w.main().await;
    let moved = w.forward("main", "dns-change").await;
    assert_eq!(w.main().await, moved);
    assert_eq!(w.parents(&head).await, std::slice::from_ref(&moved));
    assert_eq!(
        w.parents(&w.record(m).head).await,
        std::slice::from_ref(&moved)
    );
    assert_eq!(w.parents(&moved).await, [before]);
    let (old, gone) = (approve(&mut w, n).await, approve(&mut w, m).await);

    w.pass().await;
    assert_eq!(w.created().await, [] as [Value; 0]);
    let pr = w.record(n);
    assert_eq!(
        (pr.head.as_str(), pr.base_sha.as_str()),
        (head.as_str(), moved.as_str())
    );
    assert_eq!(pr.roots, ["app"]);
    let new = pr.approval.clone().unwrap();
    assert_ne!(new, old);
    assert!(pr.void.contains(&old) && pr.approved.is_none(), "{pr:?}");
    let body = w.reply(n).await;
    assert_eq!(listed(&body), ["app"], "{body}");
    assert!(
        body.contains(&format!("under the id `{new}`")) && body.contains(&moved[..12]),
        "{body}"
    );
    // no root left selected: no id
    let pr = w.record(m);
    assert!(
        pr.roots.is_empty() && pr.approval.is_none() && pr.void.contains(&gone),
        "{pr:?}"
    );
    let body = w.reply(m).await;
    assert!(
        listed(&body).is_empty() && !body.contains("under the id"),
        "{body}"
    );
    assert_eq!(w.pull(m).await["state"], "open");

    w.pass().await;
    assert_eq!(w.created().await, [] as [Value; 0]);
}

#[tokio::test]
async fn roots_approve_head_unseen_makes_nothing() {
    let mut w = RootsWorld::new(&[APP], false).await;
    let n = w.open(APP.name).await;
    let head = w.record(n).head;
    // a push whose delivery has not come
    let pushed = w
        .push(APP.name, &[("roots/app/main.tf", "# app, again\n")])
        .await;
    assert_eq!(w.pull(n).await["head"]["sha"], pushed.as_str());
    let id = approve(&mut w, n).await;
    for _ in 0..2 {
        w.pass().await;
        assert_eq!(w.created().await, [] as [Value; 0]);
        let pr = w.record(n);
        assert_eq!(
            (pr.head.as_str(), pr.approval.as_deref()),
            (head.as_str(), Some(id.as_str()))
        );
        assert_eq!(pr.approved.unwrap().merge, None);
    }
}

#[tokio::test]
async fn roots_push_after_approval_asks_again() {
    let mut w = RootsWorld::new(&[APP], false).await;
    let n = w.open(APP.name).await;
    w.hold(n, "pending").await;
    let old = approve(&mut w, n).await;
    w.pass().await;
    let pushed = w.push_delivered(n).await;
    w.hold(n, "none").await;
    for _ in 0..2 {
        w.pass().await;
        assert_eq!(w.created().await, [] as [Value; 0]);
    }
    let pr = w.record(n);
    let new = pr.approval.clone().unwrap();
    assert!(
        new != old && pr.void.contains(&old) && pr.approved.is_none(),
        "{pr:?}"
    );
    assert_eq!(pr.head, pushed);
    let body = w.reply(n).await;
    assert_eq!(listed(&body), ["app"], "{body}");
    assert!(body.contains(&pushed[..12]), "{body}");
    assert!(body.contains(&format!(
        "Waiting for an approver's approval under the id `{new}`"
    )));
    assert!(pushes::shows_void(&body, &old), "{body}");

    // the new id approved, computed this time: a push delivered while the
    // pass mints its write token, then one delivered while it reads the
    // test merge's commit, leave it nothing to create
    let again = approve(&mut w, n).await;
    assert_eq!(again, new);
    let held = push_while_held(&mut w, n, true).await;
    let pr = w.record(n);
    assert!(pr.void.contains(&new) && pr.approved.is_none(), "{pr:?}");
    let tokens = tokens::minted(&w).await;
    let last = tokens.last().unwrap();
    assert_eq!(
        last["permissions"],
        json!({"contents": "write"}),
        "{tokens:?}"
    );
    approve(&mut w, n).await;
    assert_eq!(w.record(n).approval.as_deref(), Some(held.as_str()));
    push_while_held(&mut w, n, false).await;
    let pr = w.record(n);
    assert!(pr.void.contains(&held) && pr.approved.is_none(), "{pr:?}");
}

/// Runs a pass holding its read of PR `n`'s test merge commit, and with
/// `mint` then its mint of the write token, delivers a push while held
/// and lets it go: no commit is created. The new id, the head's.
async fn push_while_held(w: &mut RootsWorld, n: u64, mint: bool) -> String {
    let test = w.pull(n).await["merge_commit_sha"]
        .as_str()
        .unwrap()
        .to_owned();
    let read = format!("/repos/{PLATFORM}/git/commits/{test}");
    // the PR's installation is the fake's first
    let minting = "/app/installations/1/access_tokens";
    w.gate.arm("GET", &read);
    let ops = w.f.ops.clone();
    let pass = tokio::spawn(async move { sandcastle_server::reconcile(&ops).await });
    w.gate.reached.notified().await;
    if mint {
        w.gate.arm("POST", minting);
        w.gate.release.notify_one();
        w.gate.reached.notified().await;
    }
    let last = w.push_delivered(n).await;
    w.gate.release.notify_one();
    pass.await.unwrap();
    assert_eq!(w.created().await, [] as [Value; 0]);
    let create = format!("/repos/{PLATFORM}/git/commits");
    let seen = w.seen.lock().unwrap().clone();
    assert!(seen.iter().any(|s| s.path == read), "{seen:?}");
    assert!(
        !mint || seen.iter().any(|s| s.method == "POST" && s.path == minting),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|s| s.method == "POST" && s.path == create),
        "{seen:?}"
    );
    assert_eq!(w.record(n).head, last);
    w.id(n)
}
