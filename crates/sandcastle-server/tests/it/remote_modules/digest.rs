//! A remote file's bytes are in the digest of the component that calls it.

use super::*;

/// After an approval, the bytes of one reached remote file changed at the
/// same pin (the double serving other content under it) make the next
/// create wait on an approval of another id; a file outside the reached
/// directories changes nothing.
#[tokio::test]
async fn a_remote_files_bytes_are_in_the_callers_digest() {
    let h = harness();
    web(&h, "main", "web-main", "# web\n");
    let m1 = modules(&h, "modules-one", "one");
    stack(
        &h,
        "infra-remote",
        &[(
            "stack/remote.tf",
            &call(
                "notice",
                &format!("github.com/demo/modules//notice?ref={m1}"),
            ),
        )],
    );
    let first = run(&h, "demo", json!({})).await;
    let first_id = approval(&first).id;
    assert_eq!(approved_seq(&h, first).await.status, Status::Ready);
    // outside the reached directories: still trusted
    let mut tree = h.github.tree(&m1);
    tree.insert("README.md".into(), ("changed".into(), false));
    h.github
        .set_commit("demo/modules", "main", &m1, tree.clone());
    assert_eq!(run(&h, "outside", json!({})).await.status, Status::Ready);
    // one reached file's bytes: another approval
    tree.insert("shared/main.tf".into(), ("# shared: other\n".into(), false));
    h.github.set_commit("demo/modules", "main", &m1, tree);
    let again = run(&h, "again", json!({})).await;
    assert_ne!(approval(&again).id, first_id);
}
