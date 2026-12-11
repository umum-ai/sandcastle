//! The installations of the GitHub App are no part of `validate`: it runs
//! offline (its context holds no GitHub and no instance), so a config whose
//! repositories span two installations, which `approve-config` refuses on
//! `gcp` (engineering/staging.md), passes it.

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
