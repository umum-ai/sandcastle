//! `create` and `wait` with `svc=#N` of a pull request whose head branch was
//! deleted, the instance's GitHub the fake GitHub served in this process on
//! the test's clock, the instance authenticating as the App: `hello=#11`
//! (PR #11 of `demo/hello`, merged, its branch `pr-deleted` gone) is
//! deployed from the PR's last head, which the fake keeps by its SHA.

use super::*;

use common::{DELETED_HEAD_GREETING, OnFake};
use sandcastle_core::{config::Settings, staging::Status};
use sandcastle_local::fake_github::USERS;

#[tokio::test]
async fn create_and_wait_deploy_the_last_head_of_a_pr_whose_branch_was_deleted() {
    let h = Harness::new();
    let (listener, url) = listen().await;
    let settings = SETTINGS
        .replace("http://sandcastle.test:8080/", &url)
        .replace("{instance}", &h.instance);
    let settings = Arc::new(Settings::from_yaml(&settings).unwrap());
    let mut f = OnFake::serve(&h, settings, listener).await;
    let sha = f.deleted_head().await;
    let s = Stand {
        h,
        url,
        router: f.router.clone(),
        tokens: tempfile::tempdir().unwrap(),
        silent: Arc::default(),
    };
    let token = s.token_of(USERS[0].1).await;
    let env = [("SANDCASTLE_TOKEN", token.as_str())];

    let created = s.cli_with(&env, "", &["create", "gone", "hello=#11"]).await;
    let created = created.yaml();
    assert_eq!(
        (&created["name"], &created["seq"]),
        (&json!("gone"), &json!(1))
    );
    let ran = f.run(&s.h, "gone", 1).await;
    assert_eq!(ran.status, Status::Ready, "{:?}", ran.error);
    let waited = s.cli_with(&env, "", &["wait", "gone"]).await.yaml();
    assert_eq!(waited["status"], "ready", "{waited}");
    assert_eq!(
        waited["composition"]["hello"],
        json!({"requested": "#11", "sha": sha})
    );
    let greetings = s.h.builder.greetings();
    assert!(
        greetings.iter().any(|g| g == DELETED_HEAD_GREETING),
        "{greetings:?}"
    );
    // without a basis, no comment: none owed, none delivered
    assert_eq!(f.ops.publish().await, [] as [String; 0]);
    assert!(f.answers.try_recv().is_err());
}
