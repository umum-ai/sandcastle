//! Builds on `gcp` settings, keyed by the context's tree: a ref the staging
//! ran before is not built again, and its reused build links Cloud Build's
//! own log of the build that made it.

use sandcastle_core::faults::Faults;
use serde_json::{Value, json};

use crate::gcp_world::{
    CONFIG, Stand,
    walk::{get, ready},
};

const NAME: &str = "first";

/// Ready on `main` (build B1), updated to `feature` (B2), updated back to
/// `main`: nothing is submitted, and `hello`'s image is B1's, reused, its
/// link B1's `logUrl`, as in the result of the seq that built it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_back_to_a_built_ref_reuses_its_build_and_its_link() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());

    let first = ready(&stand, &serve, NAME, json!({})).await;
    let second = ready(&stand, &serve, NAME, json!({"hello": "feature"})).await;
    let builds = stand.google.build.builds();
    let [b1, b2] = builds.as_slice() else {
        panic!("{builds:#?}")
    };
    let b1_log = b1["logUrl"].as_str().unwrap();
    assert_ne!(b1_log, b2["logUrl"].as_str().unwrap());
    assert_eq!(first.builds["hello"].link, b1_log);
    assert!(first.builds["hello"].built && second.builds["hello"].built);

    let third = ready(&stand, &serve, NAME, json!({})).await;
    assert_eq!(stand.google.build.builds().len(), 2, "nothing submitted");
    let hello = &third.builds["hello"];
    assert!(!hello.built, "{hello:?}");
    assert_eq!(hello.link, b1_log);
    assert_eq!(hello.digest, first.builds["hello"].digest);
    assert_eq!(hello.from, first.builds["hello"].from);
    let got = get(&serve, NAME).await;
    assert_eq!(got["seq"], third.seq, "{got:#}");
    assert_eq!(got["builds"]["hello"]["link"], b1_log, "{got:#}");
    assert_eq!(got["builds"]["hello"]["built"], Value::Bool(false));
}
