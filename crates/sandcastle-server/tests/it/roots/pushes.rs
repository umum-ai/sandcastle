//! Pushes to a PR: its id voided, its selection and reply following its
//! head.

use super::*;

/// The void ids a reply shows, struck through.
pub(super) fn shows_void(body: &str, id: &str) -> bool {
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
    assert_eq!(record(&h, 1).unwrap().void, std::slice::from_ref(&old));

    // forced back to the first head on the same base: a third id, neither
    // void one, which the same delivery again keeps
    let tree = h.github.tree(&first);
    h.github.set_commit(REPO, "pr-1", &first, tree);
    let back = event("synchronize", 1, &first);
    assert_eq!(deliver(&h, &back).await, 202);
    let third = selects(&h, 1, &first, &["network"]);
    assert!(third != old && third != new, "{third}");
    assert_eq!(record(&h, 1).unwrap().void, [old.clone(), new.clone()]);
    let body = reply(&h, 1);
    assert!(
        shows_void(&body, &old) && shows_void(&body, &new) && !shows_void(&body, &third),
        "{body}"
    );
    assert_eq!(deliver(&h, &back).await, 204);
    assert_eq!(selects(&h, 1, &first, &["network"]), third);
    assert_eq!(comments(&h, 1)[0].id, posted);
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
