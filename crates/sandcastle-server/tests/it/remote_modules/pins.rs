//! A remote module at a new pin (`engineering/staging.md`): listed, from the commit
//! of the pin approved before, only when its directories' content changed.

use super::*;

#[tokio::test]
async fn a_new_pin_is_listed_only_when_its_content_changed() {
    let h = harness();
    web(&h, "main", "web-main", "# web\n");
    let pinned = |m: &str| {
        call(
            "notice",
            &format!("github.com/demo/modules//notice?ref={m}"),
        )
    };
    let m1 = modules(&h, "modules-one", "one");
    stack(&h, "infra-one", &[("stack/remote.tf", &pinned(&m1))]);
    let first = run(&h, "first", json!({})).await;
    assert_eq!(approved_seq(&h, first).await.status, Status::Ready);

    // the same files at another commit: the stack's call alone changed
    let same = modules(&h, "modules-same", "one");
    let infra = stack(&h, "infra-same", &[("stack/remote.tf", &pinned(&same))]);
    let waiting = run(&h, "same", json!({})).await;
    let shown = serde_json::to_value(approval(&waiting).components).unwrap();
    let stack_only = json!([{
        "repo": "demo/infra",
        "path": "stack",
        "directories": [{
            "path": "stack",
            "diff_url": format!("http://127.0.0.1:1/demo/infra/compare/{}...{infra}", sha("infra-one")),
        }],
    }]);
    assert_eq!(shown, stack_only);
    assert_eq!(approved_seq(&h, waiting).await.status, Status::Ready);

    // changed content at a new pin: from the pin approved last
    let two = modules(&h, "modules-two", "two");
    stack(&h, "infra-two", &[("stack/remote.tf", &pinned(&two))]);
    let waiting = run(&h, "changed", json!({})).await;
    let shown = serde_json::to_value(approval(&waiting).components).unwrap();
    assert_eq!(
        shown[0]["remote_modules"],
        json!([
            compared("demo/modules", &same, &two, "notice"),
            compared("demo/modules", &same, &two, "shared")
        ])
    );
}
