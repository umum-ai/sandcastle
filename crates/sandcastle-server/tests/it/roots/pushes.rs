//! Pushes to a PR: its id voided, its selection and reply following its
//! head, and deliveries of older heads, or delivered twice, changing nothing.

use super::*;

/// The void ids a reply shows, struck through.
fn shows_void(body: &str, id: &str) -> bool {
    body.contains(&format!("~~`{id}`~~"))
}

/// A push to a PR with selected roots voids its id: the same reply, edited
/// in place, lists what the new head selects under a new id bound to it,
/// and shows the old id void.
#[tokio::test]
async fn roots_push_voids() {
    let h = harness();
    let first = push(&h, 1, 1, &[("roots/network/main.tf", Some("# v2\n"))]);
    assert_eq!(deliver(&h, &event("opened", 1, &first)).await, 202);
    let old = selects(&h, 1, &first, &["network"]);
    let posted = comments(&h, 1)[0].id;

    let second = push(
        &h,
        1,
        2,
        &[
            ("roots/network/main.tf", Some("# v2\n")),
            ("roots/app/main.tf", Some("# v2\n")),
        ],
    );
    assert_eq!(deliver(&h, &event("synchronize", 1, &second)).await, 202);
    let new = selects(&h, 1, &second, &["network", "app"]);
    assert_ne!(new, old);
    assert_eq!(comments(&h, 1)[0].id, posted);
    let body = reply(&h, 1);
    assert!(
        shows_void(&body, &old) && !shows_void(&body, &new),
        "{body}"
    );
    assert_eq!(record(&h, 1).unwrap().void, [old]);
}

/// A push that leaves a PR selecting no root voids its id: the same reply,
/// edited, says no root is selected any more and offers no id.
#[tokio::test]
async fn roots_push_unselects() {
    let h = harness();
    let first = push(&h, 1, 1, &[("roots/dns/main.tf", Some("# v2\n"))]);
    assert_eq!(deliver(&h, &event("opened", 1, &first)).await, 202);
    let old = selects(&h, 1, &first, &["dns"]);

    let second = push(&h, 1, 2, &[("README.md", Some("only this\n"))]);
    assert_eq!(deliver(&h, &event("synchronize", 1, &second)).await, 202);
    let pr = record(&h, 1).unwrap();
    assert_eq!(
        (pr.head.as_str(), pr.roots.len(), pr.approval),
        (second.as_str(), 0, None)
    );
    let body = reply(&h, 1);
    assert!(body.contains("No root is selected any more"), "{body}");
    assert!(!body.contains("Waiting for"), "{body}");
    assert!(shows_void(&body, &old), "{body}");
}

/// A push that makes a PR which selected no root select one gets that PR
/// its first reply, as on opening.
#[tokio::test]
async fn roots_push_selects() {
    let h = harness();
    let first = push(&h, 1, 1, &[("README.md", Some("x\n"))]);
    assert_eq!(deliver(&h, &event("opened", 1, &first)).await, 204);
    assert_eq!(h.comments.on(REPO, 1), []);

    let second = push(&h, 1, 2, &[("modules/shared/vpc.tf", Some("# v2\n"))]);
    assert_eq!(deliver(&h, &event("synchronize", 1, &second)).await, 202);
    selects(&h, 1, &second, &["network"]);
    assert_eq!(record(&h, 1).unwrap().void, Vec::<String>::new());
}

/// A late `opened` of the first head after the second's `synchronize`, and
/// a delivery taken twice, leave the selection, id and reply of the current
/// head: one comment, no new id. A head that moves while the files are read
/// is read again: what is recorded is of the head it moved to, and that
/// head's own delivery changes nothing after.
#[tokio::test]
async fn roots_stale_delivery() {
    let h = harness();
    let first = push(&h, 1, 1, &[("roots/dns/main.tf", Some("# v2\n"))]);
    let opened = event("opened", 1, &first);
    let second = push(&h, 1, 2, &[("roots/app/main.tf", Some("# v2\n"))]);
    let synchronized = event("synchronize", 1, &second);
    assert_eq!(deliver(&h, &synchronized).await, 202);
    let id = selects(&h, 1, &second, &["app"]);
    let edits = h.comments.edits.lock().unwrap().len();

    // the first head's opened, late; the second's again
    assert_eq!(deliver(&h, &opened).await, 204);
    assert_eq!(deliver(&h, &synchronized).await, 204);
    assert_eq!(selects(&h, 1, &second, &["app"]), id);
    assert_eq!(record(&h, 1).unwrap().void, Vec::<String>::new());
    assert_eq!(h.comments.edits.lock().unwrap().len(), edits);

    // a third head pushed while the second's files are read
    let third_tree = changed(&h, &[("roots/network/main.tf", Some("# v3\n"))]);
    let third = sha("pr-2-2");
    h.github.set_commit(REPO, "moved", &third, third_tree);
    let fourth = push(&h, 2, 1, &[("roots/app/main.tf", Some("# v2\n"))]);
    h.github
        .moves
        .lock()
        .unwrap()
        .push((REPO.into(), 2, third.clone()));
    assert_eq!(deliver(&h, &event("opened", 2, &fourth)).await, 202);
    let moved = selects(&h, 2, &third, &["network"]);
    assert_eq!(deliver(&h, &event("synchronize", 2, &third)).await, 204);
    assert_eq!(selects(&h, 2, &third, &["network"]), moved);
    assert_eq!(comments(&h, 2).len(), 1);
}
