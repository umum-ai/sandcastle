//! The presence check: one `HEAD` of the digest, its answer taken as it is,
//! and which of its failures may pass.

use sandcastle_core::providers::Passing;

use super::*;

/// A bundle of [`INC`] pushed to a double, and the adapter reading it.
pub(super) async fn pushed() -> (OciRegistry, Shared, String) {
    let (address, double) = registry().await;
    let registry = OciRegistry::new(Some(address), "epic-a");
    let (dir, record) = (assets(), no_record());
    let push = registry.push(INC, dir.path(), ATTEMPT, &record);
    let digest = push.await.unwrap();
    double.lock().unwrap().requests.clear();
    (registry, double, digest)
}

/// The one request of a check of `digest`.
fn once(digest: &str) -> Vec<(String, String)> {
    vec![("HEAD".into(), format!("/v2/{REPO}/manifests/{digest}"))]
}

#[tokio::test]
async fn the_check_is_one_request_whatever_it_finds() {
    let (registry, double, digest) = pushed().await;
    assert!(registry.contains(INC, &digest).await.unwrap());
    let absent = format!("sha256:{}", "1".repeat(64));
    assert!(!registry.contains(INC, &absent).await.unwrap());
    let asked = std::mem::take(&mut double.lock().unwrap().requests);
    assert_eq!(asked, [once(&digest), once(&absent)].concat());
}

#[tokio::test]
async fn a_fault_of_the_check_may_pass_a_refusal_does_not_and_neither_is_asked_twice() {
    let closed = (Fault::Silence, true, "error sending request");
    let passing = [408, 429, 500, 502, 503, 504].map(|s| (s, true));
    // a success that names no digest is no registry's answer
    let refusals = [200, 400, 401, 403, 405, 422].map(|s| (s, false));
    let statuses = (passing.into_iter().chain(refusals))
        .map(|(s, may_pass)| (Fault::Status(s), may_pass, "answered "));
    for (fault, may_pass, said) in statuses.chain([closed]) {
        let (registry, double, digest) = pushed().await;
        double.lock().unwrap().fail = Some((Trigger::Nth(0), fault));
        let e = registry.contains(INC, &digest).await.unwrap_err();
        assert_eq!(e.is::<Passing>(), may_pass, "{fault:?}: {e:#}");
        let e = format!("{e:#}");
        assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
        assert!(e.contains(said), "{fault:?}: {e}");
        if let Fault::Status(status) = fault {
            assert!(e.contains(&status.to_string()), "{e}");
        }
        assert_eq!(double.lock().unwrap().requests, once(&digest), "{fault:?}");
    }
}

#[tokio::test]
async fn a_check_where_nothing_listens_may_pass() {
    // bound and never listening: no other test's server can take the port
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let address = socket.local_addr().unwrap().to_string();
    let registry = OciRegistry::new(Some(address.clone()), "epic-a");
    let digest = format!("sha256:{}", "1".repeat(64));
    let e = registry.contains(INC, &digest).await.unwrap_err();
    assert!(e.is::<Passing>(), "{e:#}");
    let e = format!("{e:#}");
    assert!(e.contains(&registry.reference(INC, &digest)), "{e}");
    assert!(e.contains(&format!("the registry {address}")), "{e}");
    assert!(e.contains("Connection refused"), "{e}");
}
