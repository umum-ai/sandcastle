//! A reclamation beside a read: waited out, its wait in no time of the
//! read's, what was used before it kept.

use super::*;

/// `aa`'s create under way with `zz`, an earlier staging, destroyed and its
/// stored bytes owed: a pass of the reconciler reclaims them. The `read`s
/// made before `aa`'s, and its run.
async fn beside_owed(read: Read) -> (Harness, usize, tokio::task::JoinHandle<ResultBlock>) {
    let named = assets_config("{STAGING: '{name}'}");
    let h = Harness::with_config("test", Arc::<FakeDocker>::default(), &named);
    h.ready("zz", json!({})).await;
    h.destroyed("zz").await;
    read.arrange(&h);
    let earlier = read.of(&h).count();
    h.create("aa", json!({})).await.unwrap();
    let (_, run) = h.spawn_run("aa", 1);
    (
        h,
        earlier,
        tokio::spawn(async { run.await.unwrap().unwrap() }),
    )
}

/// A pass whose reclamation holds the registry until the sender sends.
async fn held(
    h: &Harness,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<Vec<String>>,
) {
    let collector = h.registry.pause_collector();
    let ops = Arc::new(h.new_ops());
    let pass = tokio::spawn(async move { sandcastle_server::reconcile(&ops).await });
    h.registry.collector_paused.notified().await;
    (collector, pass)
}

/// Ten minutes pass, the read waiting for the release.
async fn ten_minutes(h: &Harness) {
    for _ in 0..600 {
        h.clock.until_sleeping(1).await;
        h.advance(1);
    }
}

#[tokio::test]
async fn a_repeat_due_under_a_reclamation_waits_for_its_end_beside_the_three_minutes() {
    for read in Read::ALL {
        let (h, earlier, run) = beside_owed(read).await;
        let reads = read.of(&h);
        reads.always(Fault::Status(503));
        // the third fault, 15 s into the read; its pause is 20 s
        until_paused(&h, reads, earlier + 3).await;
        let (release, pass) = held(&h).await;
        ten_minutes(&h).await;
        assert_eq!(reads.count(), earlier + 3, "{read:?}: asked while held");
        release.send(()).unwrap();
        pass.await.unwrap();
        read.failed(h.driven(run).await.unwrap(), &pushed(&h));
        // 35 s were used when the wait began: the rest is as with no wait
        let began = began(reads, earlier);
        assert_eq!(began[..3], FAULTY[..3], "{read:?}");
        let waited = began[3] - FAULTY[3];
        assert!((579..=582).contains(&waited), "{read:?}: {began:?}");
        let rest: Vec<_> = began[3..].iter().map(|at| at - waited).collect();
        assert_eq!(rest, FAULTY[3..], "{read:?}");
        assert_eq!(made(&h), (2, 2), "{read:?}");
    }
}

/// The call the reclamation cut is no fault and its time is not used: the
/// next attempt comes at the release, and the pause after it is the one
/// that was due.
#[tokio::test]
async fn an_attempt_a_reclamation_interrupted_counts_for_nothing() {
    for read in Read::ALL {
        let (h, earlier, run) = beside_owed(read).await;
        let (reads, fault) = (read.of(&h), Fault::Status(503));
        reads.meet(&[fault, fault, Fault::Silent]);
        reads.always(fault);
        while reads.count() < earlier + 3 {
            h.clock.until_sleeping(1).await;
            h.advance(1);
            tokio::task::yield_now().await;
        }
        let (release, pass) = held(&h).await;
        ten_minutes(&h).await;
        assert_eq!(reads.count(), earlier + 3, "{read:?}: asked while held");
        release.send(()).unwrap();
        pass.await.unwrap();
        read.failed(h.driven(run).await.unwrap(), &pushed(&h));
        let began = began(reads, earlier);
        let released = began[3];
        let rest: Vec<_> = began[3..].iter().map(|at| at - released).collect();
        assert_eq!(rest, [0, 20, 60, 140], "{read:?}: {began:?}");
    }
}

#[tokio::test]
async fn a_reclamation_within_a_pause_moves_no_attempt() {
    let (h, earlier, run) = beside_owed(Read::Check).await;
    let checks = &h.registry.checks;
    checks.always(Fault::Status(503));
    until_paused(&h, checks, earlier + 3).await;
    sandcastle_server::reconcile(&h.ops).await;
    let ended = "reclamation of the registry's stored bytes ended";
    assert_eq!(h.said().last().unwrap(), ended);
    failed(h.driven(run).await.unwrap(), &pushed(&h));
    assert_eq!(began(&h.registry.checks, earlier), FAULTY);
}
