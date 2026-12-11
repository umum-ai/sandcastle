//! The locks Sandcastle never releases on a root's state on Google Cloud
//! (`engineering/gcp-recovery.md#root-backend-locks`): anyone else's, one whose owner cannot be
//! shown, an interrupted apply's before its root's unlock, one of a start
//! that outlives the wait, and any of another kind of backend. The plan or
//! the apply fails, and the reply and the status say the tool's message,
//! which names the lock.

use sandcastle_core::{clock::Clock, ops::LEASE_LIVENESS};
use sandcastle_gcp::root_locks::LOCK_WAIT;

use crate::gcp_world::{
    APPROVER,
    roots::{NETWORK, NETWORK_DNS, ROOTS_ACCOUNT, Roots, STATES},
    roots_locks::{NETWORK_S3, S3, owner, taken_by},
};

/// Locks of no start of Sandcastle's, each with what the message names it
/// by.
fn foreign() -> Vec<(Vec<u8>, &'static str)> {
    let unknown = "sandcastle-00000000000000000000000000000000@localhost";
    vec![
        (taken_by("alice@laptop"), "Who:       alice@laptop"),
        (taken_by("root@localhost"), "Who:       root@localhost"),
        (taken_by(unknown), "Who:       sandcastle-0000"),
        (taken_by("sandcastle-@localhost"), "Who:       sandcastle-@"),
        (
            taken_by("sandcastle-../x@h"),
            "Who:       sandcastle-../x@h",
        ),
        (b"{\"ID\": \"x\"}".to_vec(), "Lock Info:"),
        (
            b"no lock info".to_vec(),
            "gs://platform-states/network/default.tflock",
        ),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_fails_a_plan_and_stays() {
    fail_a_plan(&foreign()[..3]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_of_no_readable_owner_fails_a_plan_and_stays() {
    fail_a_plan(&foreign()[3..]).await;
}

/// Each of `locks` fails a plan of a PR, and stays.
async fn fail_a_plan(locks: &[(Vec<u8>, &str)]) {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    for (lock, names) in locks {
        let generation = roots.plant("network", lock);
        roots.planned(n).await;
        let cause = roots.cause(n, "network").await;
        assert!(cause.contains("Error acquiring the state lock"), "{cause}");
        assert!(cause.contains(names), "{names}: {cause}");
        let google = &roots.stand.google;
        let there = google.object(STATES, "network/default.tflock");
        assert_eq!(there, Some((generation, lock.clone())));
        roots.act(n, "push").await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_fails_an_apply_and_stays() {
    fails_an_apply(foreign().swap_remove(0)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_of_no_readable_owner_fails_an_apply_and_stays() {
    fails_an_apply(foreign().pop().unwrap()).await;
}

/// The lock fails the apply of a PR, and stays.
async fn fails_an_apply((lock, names): (Vec<u8>, &str)) {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    let set = roots.planned(n).await;
    let generation = roots.plant("network", &lock);
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;
    assert_eq!(roots.run(&apply).await, Ok(true));
    roots.pass().await;
    let cause = roots.cause(n, "network").await;
    assert!(cause.contains(names), "{names}: {cause}");
    let there = roots.stand.google.object(STATES, "network/default.tflock");
    assert_eq!(there, Some((generation, lock)));
}

/// The state does not exist yet, so `init` itself fails on the lock: a
/// plan's message is told as any, a drift plan's in its output.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_that_fails_an_init_is_told_too() {
    let roots = Roots::quiet().await;
    let google = &roots.stand.google;
    google.remove(STATES, "network/default.tfstate");
    let generation = roots.plant("network", &taken_by("alice@laptop"));
    let n = roots.open(NETWORK).await;
    roots.planned(n).await;
    let cause = roots.cause(n, "network").await;
    assert!(cause.contains("tofu init failed"), "{cause}");
    assert!(cause.contains("Who:       alice@laptop"), "{cause}");

    let drift = roots.rest("POST", "/v1/drift-plans", APPROVER).await;
    let ran = roots.executions("drift-run").pop().unwrap();
    assert_eq!(roots.run(&ran).await, Ok(true));
    let output = format!(
        "roots/run/drift-plans/{}/network",
        drift["run"].as_str().unwrap()
    );
    let output = roots.stored(&output);
    assert_eq!(output["state"], "failed");
    let text = output["output"].as_str().unwrap();
    assert!(text.contains("Who:       alice@laptop"), "{text}");
    let lock = roots.lock("network").unwrap();
    assert_eq!(lock, (generation, "alice@laptop".into()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_of_a_living_start_fails_the_plan_that_waited() {
    outlived("root-run").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_of_a_living_start_fails_the_apply_that_waited() {
    outlived("root-apply").await;
}

/// A living start's lock outlives the wait of the run of `verb` that met
/// it, which renews its own lease meanwhile and then fails.
async fn outlived(verb: &str) {
    let roots = Roots::quiet().await;
    let (one, two) = (roots.open(NETWORK).await, roots.open(NETWORK_DNS).await);
    let apply = verb == "root-apply";
    let set = if apply {
        roots.planned(two).await
    } else {
        String::new()
    };
    let living = roots.planning(one).await;
    let held = roots.tofu().hold("plan");
    let container = roots.start(&living);
    held.reached.await.unwrap();
    let met = if apply {
        roots.apply(&set).await;
        roots.launched(verb).await
    } else {
        roots.planning(two).await
    };
    let lock = roots.lock("network");
    let (done, waited) = roots.waited(roots.start(&met), 1).await;
    assert_eq!(done, Ok(true));
    assert_eq!(waited, LOCK_WAIT);
    let reads = roots.stand.clock.now();
    let run = roots.mark(&met)["run"].as_str().unwrap().to_owned();
    let record = if apply { "applies" } else { "runs" };
    let record = roots.stored(&format!("roots/run/{record}/{run}"));
    let renewed = std::time::Duration::from_secs(record["renewed"].as_u64().unwrap());
    assert!(
        reads.checked_sub(renewed).unwrap() < LEASE_LIVENESS,
        "{record}"
    );
    roots.pass().await;
    let cause = roots.cause(two, "network").await;
    assert!(cause.contains(&owner(&living)), "{cause}");
    assert_eq!(roots.lock("network"), lock);
    roots.kill(&living, container).await;
}

/// A dead apply's lock on a root no unlock released from its set: another
/// root's unlock is none of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_of_an_apply_whose_root_was_not_unlocked_stays() {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK).await;
    let set = roots.planned(n).await;
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;
    roots.killed_in(&apply, "apply").await;
    roots.stale();
    roots.pass().await;
    let generation = roots.plant("dns", &taken_by(&owner(&apply)));
    roots.unlock("network").await;
    let other = roots.open(NETWORK_DNS).await;
    roots.planned(other).await;
    let cause = roots.cause(other, "dns").await;
    assert!(cause.contains(&owner(&apply)), "{cause}");
    assert_eq!(roots.lock("dns").unwrap(), (generation, owner(&apply)));
    // its own root's went
    assert_eq!(roots.lock("network"), None);
}

/// Another kind of backend: even a dead start's own lock stays, in a plan
/// and in an apply, and no bucket is asked for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_foreign_lock_of_another_kind_of_backend_is_nobodys_to_release() {
    let roots = Roots::quiet().await;
    let google = &roots.stand.google;
    let lock = || google.object(S3, "network/default.tflock").unwrap();
    let before = google.storage_calls().len();
    let n = roots.open(NETWORK_S3).await;
    let dead = roots.planning(n).await;
    roots.killed_in(&dead, "plan").await;
    let left = lock();
    roots.stale();
    let next = roots.launched("root-run").await;
    assert_eq!(roots.run(&next).await, Ok(true));
    roots.pass().await;
    let cause = roots.cause(n, "network").await;
    assert!(cause.contains(&owner(&dead)), "{cause}");
    assert_eq!(lock(), left);

    google.remove(S3, "network/default.tflock");
    roots.act(n, "push").await;
    let set = roots.planned(n).await;
    google.put(S3, "network/default.tflock", &left.1, None);
    let left = lock();
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;
    assert_eq!(roots.run(&apply).await, Ok(true));
    roots.pass().await;
    let cause = roots.cause(n, "network").await;
    assert!(cause.contains(&owner(&dead)), "{cause}");
    assert_eq!(lock(), left);
    let calls = google.storage_calls().into_iter().skip(before);
    let mut calls = calls.filter(|c| c.caller == ROOTS_ACCOUNT && c.bucket != "store");
    assert_eq!(calls.next(), None);
}
