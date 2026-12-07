//! *Deleting*: a live remover is never taken over; a dead one's delete is
//! taken up only one interval past its dispatch, and never lands late.

use super::*;

#[tokio::test]
async fn a_live_remover_is_never_taken_over_and_a_liveness_probe_that_cannot_tell_counts_as_alive()
{
    let h = harness(STAGED);
    let digest = due(&h).await;
    let release = h.registry.pause(Call::Delete);
    let a = Arc::new(h.new_ops());
    let removal = spawn_pass_of(&a);
    h.registry.trapped.notified().await;
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.clock.until_sleeping(2).await;

    // its delete unanswered, A's pass ends; A lives and the removal stays its own
    h.advance(ANSWER);
    let lines = removal.await.unwrap();
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    let deleting = record(&h, &digest).unwrap().deleting.unwrap();
    assert_eq!(
        (&deleting.by, deleting.unanswered),
        (&a.me, Some(deleting.at))
    );

    // far past the interval (within the recreated staging's TTL), another
    // Ops's passes: one whose probe cannot tell, one that finds it alive
    h.advance(3 * INTERVAL);
    let other = h.new_ops();
    for fails in [true, false] {
        if fails {
            h.executor.alive_fails.lock().unwrap().insert(a.me.clone());
        }
        h.clock.until_sleeping(1).await;
        let lines = sandcastle_server::reconcile(&other).await;
        assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
        assert_eq!(h.registry.deletes(), [] as [String; 0]);
        assert_eq!(record(&h, &digest).unwrap().deleting.unwrap().by, a.me);
        assert!(!run.is_finished());
    }
    assert!(h.executor.alive_fails.lock().unwrap().is_empty());

    // A's delete lands; A's next pass finds the digest absent and finishes
    release.send(()).unwrap();
    while h.registry.deletes().is_empty() {
        tokio::task::yield_now().await;
    }
    let lines = sandcastle_server::reconcile(&a).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let at = reference(&h, INC, &digest);
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(h.registry.deletes(), [&deleted, &absent].map(String::clone));
    let log = log(&h);
    let at = log.iter().position(|l| *l == deleted).unwrap();
    assert_eq!(log[at + 1..], [absent, format!("pushed {digest}")]);
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn an_unanswered_delete_keeps_its_removal_unfinished_until_one_interval_past_it() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    let release = h.registry.pause(Call::Delete);
    let a = Arc::new(h.new_ops());
    let removal = spawn_pass_of(&a);
    h.registry.trapped.notified().await;
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.clock.until_sleeping(2).await;
    let sent = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
    advance_to(&h, sent + ANSWER);
    assert_eq!(naming(&removal.await.unwrap(), &digest), [] as [String; 0]);
    let unanswered = record(&h, &digest).unwrap().deleting.unwrap().unanswered;
    assert_eq!(unanswered, Some(Duration::from_secs(sent)));

    // within one interval of it, A's next delete is answered, yet the
    // removal stays deleting and the holder waits: the first may still land
    h.advance(5);
    let lines = sandcastle_server::reconcile(&a).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    h.advance(1);
    h.clock.until_sleeping(1).await;
    assert!(record(&h, &digest).unwrap().deleting.is_some());
    assert!(!run.is_finished());
    let at = reference(&h, INC, &digest);
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(h.registry.deletes(), std::slice::from_ref(&deleted));

    // it lands; past one interval of it, A finishes the removal
    release.send(()).unwrap();
    while h.registry.deletes().len() < 2 {
        tokio::task::yield_now().await;
    }
    advance_to(&h, sent + INTERVAL + 1);
    h.clock.until_sleeping(1).await;
    let lines = sandcastle_server::reconcile(&a).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let log = log(&h);
    let at = log.iter().position(|l| *l == deleted).unwrap();
    let tail = [&absent, &absent, &format!("pushed {digest}")].map(String::clone);
    assert_eq!(log[at + 1..], tail);
    assert!(h.registry.holds(INC, &digest));
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}

#[tokio::test]
async fn a_dead_removers_deleting_is_taken_up_only_past_one_interval_and_a_waiting_holder_proceeds()
{
    for point in ["sweep-after-deleting", "sweep-after-registry-delete"] {
        let h = harness(STAGED);
        let digest = due(&h).await;
        let reached = h.faults.arm(point);
        let (remover, removal) = spawn_pass(&h);
        reached.await.unwrap();
        removal.abort();
        h.executor.kill(&remover);
        let since = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
        let seq = back(&h).await;
        let (_, run) = h.spawn_run("aa", seq);
        h.clock.until_sleeping(1).await;

        // dead for one interval: not taken up
        advance_to(&h, since + INTERVAL);
        h.clock.until_sleeping(1).await;
        let lines = pass(&h).await;
        assert!(naming(&lines, &digest).is_empty(), "{point}: {lines:?}");
        assert_eq!(record(&h, &digest).unwrap().deleting.unwrap().by, remover);
        let sent = h.registry.deletes().len();
        assert_eq!(sent, usize::from(point == "sweep-after-registry-delete"));
        assert!(!run.is_finished());

        // past it: taken up and finished, with one line
        h.advance(1);
        h.clock.until_sleeping(1).await;
        let lines = pass(&h).await;
        assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)], "{point}");
        assert_eq!(h.registry.deletes().len(), sent + 1, "{point}");
        let result = h.driven(run).await.unwrap().unwrap();
        assert_eq!(result.status, Status::Ready, "{point}: {:?}", result.error);
        assert_eq!(log(&h).last().unwrap(), &format!("pushed {digest}"));
        assert!(h.registry.holds(INC, &digest));
        assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
    }
}

#[tokio::test]
async fn a_delete_answered_after_its_remover_died_lands_before_a_holder_pushes_again() {
    let h = harness(STAGED);
    let digest = due(&h).await;
    h.registry
        .trap(Call::Delete, Trap::Delay(Duration::from_secs(20)));
    let (remover, removal) = spawn_pass(&h);
    h.registry.trapped.notified().await;
    removal.abort();
    h.executor.kill(&remover);
    let since = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    // the holder and the delete in flight
    h.clock.until_sleeping(2).await;
    let lines = pass(&h).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    assert_eq!(h.registry.deletes(), [] as [String; 0]);

    // the delete is answered: it drops the digest, the holder's push too
    advance_to(&h, since + 20);
    while h.registry.deletes().is_empty() {
        tokio::task::yield_now().await;
    }
    h.clock.until_sleeping(1).await;
    assert!(!h.registry.holds(INC, &digest));
    assert!(!run.is_finished());

    // past one interval the removal is taken up; its delete answers 404, done
    advance_to(&h, since + INTERVAL + 1);
    h.clock.until_sleeping(1).await;
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let (pushed, at) = (format!("pushed {digest}"), reference(&h, INC, &digest));
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(
        log_of(&h, &digest),
        [&pushed, &pushed, &deleted, &absent, &pushed].map(String::clone)
    );
    assert!(h.registry.holds(INC, &digest));
}

#[tokio::test]
async fn a_retried_delete_is_timed_from_its_own_dispatch_so_its_remover_dying_after_it_waits_one_interval()
 {
    let h = harness(STAGED);
    let digest = due(&h).await;
    h.registry.trap(Call::Delete, Trap::Fail);
    let a = Arc::new(h.new_ops());
    let lines = sandcastle_server::reconcile(&a).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    let seq = back(&h).await;
    let (_, run) = h.spawn_run("aa", seq);
    h.clock.until_sleeping(1).await;

    // past one interval of the first, A retries; the retry is in flight
    // when A dies
    h.advance(INTERVAL + 5);
    h.registry
        .trap(Call::Delete, Trap::Delay(Duration::from_secs(20)));
    let removal = spawn_pass_of(&a);
    h.registry.trapped.notified().await;
    removal.abort();
    h.executor.kill(&a.me);
    let sent = record(&h, &digest).unwrap().deleting.unwrap().at.as_secs();
    assert_eq!(sent, h.now().as_secs());
    h.clock.until_sleeping(2).await;
    h.advance(1);
    h.clock.until_sleeping(2).await;
    let lines = pass(&h).await;
    assert!(naming(&lines, &digest).is_empty(), "{lines:?}");
    assert_eq!(record(&h, &digest).unwrap().deleting.unwrap().by, a.me);
    assert!(!run.is_finished());

    // the retry lands; past one interval of it the removal is taken up
    advance_to(&h, sent + 20);
    while h.registry.deletes().is_empty() {
        tokio::task::yield_now().await;
    }
    advance_to(&h, sent + INTERVAL + 1);
    h.clock.until_sleeping(1).await;
    let lines = pass(&h).await;
    assert_eq!(naming(&lines, &digest), [line(&h, &digest, 1)]);
    let result = h.driven(run).await.unwrap().unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let (pushed, at) = (format!("pushed {digest}"), reference(&h, INC, &digest));
    let (deleted, absent) = (format!("deleted {at}"), format!("absent {at}"));
    assert_eq!(
        log_of(&h, &digest),
        [&pushed, &pushed, &deleted, &absent, &pushed].map(String::clone)
    );
    assert!(h.registry.holds(INC, &digest));
    assert!(page(&h, "aa").await.starts_with("<h1>aa</h1>"));
}
