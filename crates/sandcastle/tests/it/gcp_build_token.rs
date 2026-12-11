//! `builder-access-token` on `gcp` settings: an access token of the
//! builder minted by the execution (the deployer) right before each build
//! that misses the index, read only, added as a version of the token secret
//! that the build's fetch step reads by its number, and destroyed when the
//! build ends; a version a dead execution left dies with the next mint.

use std::time::Duration;

use sandcastle_core::faults::Faults;
use serde_json::json;

use crate::{
    gcp_build_secrets::{fetch, kept_nowhere, mounts},
    gcp_world::{
        CONFIG, PROJECT, Stand,
        secrets::{TOKEN_SECRET, built_with},
        tofu::DEPLOYER,
        walk::{approve, create, ready},
    },
};

const NAME: &str = "first";
const BUILDER: &str = "b@p.iam.gserviceaccount.com";

/// The token secret's versions: each one's state and data.
fn versions(stand: &Stand) -> Vec<(String, String)> {
    stand.google.secrets.versions(PROJECT, TOKEN_SECRET)
}

fn version(state: &str, data: &str) -> (String, String) {
    (state.into(), data.into())
}

/// Two versions an execution left over an hour ago are destroyed by the
/// first mint, a younger one kept; the first create waits for its approval
/// and mints nothing; its build, and an update's that misses the index,
/// each get a token minted by the deployer for the builder, read only, for
/// at most an hour, in a version of their own that their fetch step reads by
/// its number and that is destroyed when the build ends; an update back to
/// the first ref hits the index and mints nothing. No token is in a request
/// or kept anywhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_token_gcp_minted_for_each_build() {
    let config = built_with(CONFIG, "hello", "access", "access: builder-access-token");
    let stand = Stand::new(&config).await;
    let secrets = &stand.google.secrets;
    secrets.add(PROJECT, TOKEN_SECRET, "left-one");
    secrets.add(PROJECT, TOKEN_SECRET, "left-two");
    stand.clock.advance(Duration::from_secs(3601));
    secrets.add(PROJECT, TOKEN_SECRET, "young");
    let serve = stand.serve(Faults::default());

    let waiting = create(&stand, &serve, NAME, json!({})).await;
    let approval = waiting.approval.expect("the first create waits");
    assert!(stand.google.iam.mints().is_empty(), "no build, no mint");
    let first = approve(&stand, &serve, &approval.id).await.1;
    let [mint] = stand.google.iam.mints().try_into().unwrap();
    assert_eq!(mint.caller, DEPLOYER);
    assert_eq!(mint.target, BUILDER);
    assert_eq!(
        mint.scope,
        ["https://www.googleapis.com/auth/devstorage.read_only"]
    );
    assert_eq!(mint.lifetime, "3600s");
    assert_eq!(
        versions(&stand),
        [
            version("DESTROYED", ""),
            version("DESTROYED", ""),
            version("ENABLED", "young"),
            version("DESTROYED", ""),
        ]
    );
    let [build] = stand.google.build.builds().try_into().unwrap();
    let steps = build["steps"].as_array().unwrap();
    assert_eq!(steps[0], fetch("builder-access-token", TOKEN_SECRET, "4"));
    assert_eq!(
        mounts(&steps[1]),
        ["id=access,src=/sandcastle-secrets/builder-access-token"]
    );

    let second = ready(&stand, &serve, NAME, json!({"hello": "feature"})).await;
    let mints = stand.google.iam.mints();
    assert_eq!(mints.len(), 2, "{mints:?}");
    let builds = stand.google.build.builds();
    assert_eq!(builds.len(), 2);
    let steps = builds[1]["steps"].as_array().unwrap();
    assert_eq!(steps[0], fetch("builder-access-token", TOKEN_SECRET, "5"));
    assert_eq!(versions(&stand).len(), 5);
    assert_eq!(versions(&stand)[4], version("DESTROYED", ""));

    let third = ready(&stand, &serve, NAME, json!({})).await;
    assert!(!third.builds["hello"].built);
    assert_eq!(stand.google.iam.mints().len(), 2, "a hit mints nothing");
    assert_eq!(stand.google.build.builds().len(), 2);
    assert_eq!(versions(&stand).len(), 5);
    assert!(first.builds["hello"].built && second.builds["hello"].built);
    for minted in mints {
        kept_nowhere(&stand, &serve, &minted.token, third.seq).await;
    }
}
