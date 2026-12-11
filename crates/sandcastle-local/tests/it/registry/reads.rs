//! The reads of a tag and of a bundle in a staging's run: each kind of a
//! fault that may pass is told as one to the core, which asks again
//! (`engineering/staging.md#retrying-external-reads`), and the next request answers.

use sandcastle_core::{
    again::{SILENCE, reading},
    clock::ManualClock,
    providers::Passing,
};

use super::*;

/// `read` inside a run whose one request may hang: 20 s pass then.
async fn within<T>(double: &Shared, read: impl Future<Output = T>) -> T {
    let clock = Arc::new(ManualClock::new(std::time::Duration::ZERO));
    let hung = double.lock().unwrap().hung.clone();
    let silence = async {
        hung.notified().await;
        clock.until_limited().await;
        clock.advance(SILENCE);
        std::future::pending::<()>().await;
    };
    tokio::select! {
        end = reading(clock.clone(), read) => end,
        () = silence => unreachable!(),
    }
}

#[tokio::test]
async fn each_kind_of_fault_of_a_bundles_download_may_pass_and_so_may_one_of_a_tag() {
    let (registry, double, digest) = check::pushed().await;
    let layer = registry.pull(INC, &digest).await.unwrap();
    for (fault, said) in [
        (Fault::Status(503), "answered 503"),
        (Fault::Status(429), "answered 429"),
        (Fault::Silence, "error sending request"),
        (Fault::Hang, "nothing came for 20s"),
        (Fault::Cut, "error decoding response body"),
    ] {
        double.lock().unwrap().fail = Some((Trigger::Matches(Method::GET, "/blobs/"), fault));
        let e = within(&double, registry.pull(INC, &digest)).await;
        let e = e.unwrap_err();
        assert!(e.is::<Passing>(), "{fault:?}: {e:#}");
        assert!(format!("{e:#}").contains(said), "{fault:?}: {e:#}");
        let anew = within(&double, registry.pull(INC, &digest)).await;
        assert_eq!(anew.unwrap(), layer, "{fault:?}");
    }
    let find = || registry.find(INC, ATTEMPT);
    let tag = Trigger::Matches(Method::GET, ATTEMPT);
    double.lock().unwrap().fail = Some((tag, Fault::Status(503)));
    assert!(within(&double, find()).await.unwrap_err().is::<Passing>());
    assert_eq!(within(&double, find()).await.unwrap(), Some(digest));
}
