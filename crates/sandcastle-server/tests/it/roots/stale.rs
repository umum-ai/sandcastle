//! Deliveries of older heads, or taken twice, changing nothing; a revision
//! read across a push, a newer head's write or a move of the base.

use super::*;

/// A late `opened` of the first head after the second's `synchronize`, and
/// a delivery taken twice, leave the selection, id and reply of the current
/// head: one comment, no new id. A head that moves while the files are read
/// is read again: what is recorded is of the head it moved to, and that
/// head's own delivery changes nothing after. A delivery held before its
/// write while a newer head's is taken whole loses its write and, taken
/// again, is stale. A base that moves while the files are read is read
/// again: the record and its id are bound to the base around the read.
#[tokio::test]
async fn roots_stale_delivery() {
    let h = harness();
    late_and_twice(&h).await;
    head_moved_during_files(&h).await;
    overtaken_before_its_write(&h).await;
    base_moved_during_files(&h).await;
}

async fn late_and_twice(h: &Harness) {
    let first = push(h, 1, 1, &[("roots/dns/main.tf", Some("# v2\n"))]);
    let opened = event("opened", 1, &first);
    let second = push(h, 1, 2, &[("roots/app/main.tf", Some("# v2\n"))]);
    let synchronized = event("synchronize", 1, &second);
    assert_eq!(deliver(h, &synchronized).await, 202);
    let id = selects(h, 1, &second, &["app"]);
    let edits = h.comments.edits.lock().unwrap().len();

    // the first head's opened, late; the second's again
    assert_eq!(deliver(h, &opened).await, 204);
    assert_eq!(deliver(h, &synchronized).await, 204);
    assert_eq!(selects(h, 1, &second, &["app"]), id);
    assert_eq!(record(h, 1).unwrap().void, Vec::<String>::new());
    assert_eq!(h.comments.edits.lock().unwrap().len(), edits);
}

async fn head_moved_during_files(h: &Harness) {
    let third_tree = changed(h, &[("roots/network/main.tf", Some("# v3\n"))]);
    let third = sha("pr-2-2");
    h.github.set_commit(REPO, "moved", &third, third_tree);
    let fourth = push(h, 2, 1, &[("roots/app/main.tf", Some("# v2\n"))]);
    h.github
        .moves
        .lock()
        .unwrap()
        .push((REPO.into(), 2, third.clone()));
    assert_eq!(deliver(h, &event("opened", 2, &fourth)).await, 202);
    let moved = selects(h, 2, &third, &["network"]);
    assert_eq!(deliver(h, &event("synchronize", 2, &third)).await, 204);
    assert_eq!(selects(h, 2, &third, &["network"]), moved);
    assert_eq!(comments(h, 2).len(), 1);
}

/// The first head's `opened`, held once its files are read and before its
/// write; the second head's `synchronize` taken whole meanwhile.
async fn overtaken_before_its_write(h: &Harness) {
    let first = push(h, 3, 1, &[("roots/dns/main.tf", Some("# v2\n"))]);
    let (reached, release) = h.faults.hold("before-root-pr-record");
    let opened = event("opened", 3, &first);
    let late = deliver(h, &opened);
    tokio::pin!(late);
    tokio::select! {
        biased;
        _ = reached => {}
        status = &mut late => panic!("{status}"),
    }
    let second = push(h, 3, 2, &[("roots/app/main.tf", Some("# v2\n"))]);
    assert_eq!(deliver(h, &event("synchronize", 3, &second)).await, 202);
    let id = selects(h, 3, &second, &["app"]);

    release.send(()).unwrap();
    assert_eq!(late.await, 204);
    assert_eq!(selects(h, 3, &second, &["app"]), id);
    let pr = record(h, 3).unwrap();
    assert_eq!((pr.selection, pr.void), (1, Vec::<String>::new()));
}

/// `main` moves while the files are read, the head held; it gains a file
/// of `dns` the PR does not touch, which GitHub's comparison from the
/// merge base does not list.
async fn base_moved_during_files(h: &Harness) {
    let head = push(h, 4, 1, &[("roots/network/main.tf", Some("# v2\n"))]);
    let moved = sha("main-moved");
    let tree = changed(h, &[("roots/dns/extra.tf", Some("# base only\n"))]);
    h.github.set_commit(REPO, "next", &moved, tree);
    let base_move = (REPO.to_owned(), moved.clone());
    h.github.base_moves.lock().unwrap().push(base_move);
    assert_eq!(deliver(h, &event("opened", 4, &head)).await, 202);
    assert_eq!(h.github.branch(REPO, "main"), moved);
    assert_eq!(record(h, 4).unwrap().base_sha, moved);
    selects(h, 4, &head, &["network"]);
}
