//! `builder-access-token` when the execution loses its build's end: the
//! token secret's version stays while the build may still run, and the
//! `find` that sees it end destroys it.

use std::collections::BTreeMap;

use sandcastle_core::providers::{Attempt, Builder};
use sandcastle_gcp::double::faults::{Asked, Fault};

use super::build::stand_with;

const TOKEN_SECRET: &str = "sc-build-token";

/// A poll that fails after the create leaves the build queued with its
/// version enabled; once the build ends, `find` destroys that version.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_end_keeps_the_version_until_find_sees_the_build_end() {
    let s = stand_with(Some(TOKEN_SECRET)).await;
    s.google.secrets.create("p", TOKEN_SECRET);
    s.google.secrets.clock(s.clock.clone());
    s.google.iam.clock(s.clock.clone());
    s.google.build.hold_builds();
    s.google.faults.meet(Asked::Build, Fault::Status(503), 1);
    let mut request = s.request("a1");
    request.secrets = BTreeMap::from([("pkg".into(), "builder-access-token".into())]);

    let lost = s.builder.build(&request).await.unwrap_err();
    assert!(format!("{lost:#}").contains("503"), "{lost:#}");
    let [mint] = s.google.iam.mints().try_into().unwrap();
    let versions = s.google.secrets.versions("p", TOKEN_SECRET);
    assert_eq!(versions, [("ENABLED".into(), mint.token.clone())]);

    assert_eq!(s.builder.find("a1").await.unwrap(), Attempt::Running);
    let versions = s.google.secrets.versions("p", TOKEN_SECRET);
    assert_eq!(versions, [("ENABLED".into(), mint.token)]);

    s.google.build.finish(&s.id("a1"), "FAILURE");
    assert_eq!(s.builder.find("a1").await.unwrap(), Attempt::Absent);
    let versions = s.google.secrets.versions("p", TOKEN_SECRET);
    assert_eq!(versions, [("DESTROYED".into(), String::new())]);
}
