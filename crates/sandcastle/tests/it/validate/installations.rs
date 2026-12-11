//! Offline `validate` accepts repositories across App installations. Google
//! Cloud checks that constraint at config approval.
//!
//! See `engineering/staging.md`.

use super::*;

/// The stand's config reading `demo-second/hello` too, the second
/// installation's repository: no problems, none named of an installation.
#[tokio::test]
async fn a_config_spanning_two_installations_has_no_problem_offline() {
    let dir = tempfile::tempdir().unwrap();
    let config = config_file(dir.path(), |y| {
        replaced(&y, "repos: [", "repos: [demo-second/hello, ")
    });
    let out = validate_stand(&config, "main", "main").await.clean();
    assert!(out.ends_with("no problems\n"), "{out}");
    assert!(!out.contains("installation"), "{out}");
}
