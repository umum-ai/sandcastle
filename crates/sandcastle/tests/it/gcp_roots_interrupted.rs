//! An apply of the long-lived roots killed midway on Google Cloud
//! (`engineering/gcp-recovery.md#root-backend-locks`): it reads `apply interrupted`, keeps the
//! outcomes it had and its holds, and the lock it left stays until an
//! approver's `unlock-root`, after which the root is planned and applied
//! with nobody clearing a lock.

use sandcastle_core::roots::ROOT_LOCKS;

use crate::gcp_world::{
    APPROVER,
    roots::{NETWORK_DNS, PLATFORM, Roots},
    roots_locks::owner,
};

/// The PR of both roots, its apply run launched.
async fn applying() -> (Roots, u64, sandcastle_gcp::double::run::Ran) {
    let roots = Roots::quiet().await;
    let n = roots.open(NETWORK_DNS).await;
    let set = roots.planned(n).await;
    roots.apply(&set).await;
    let apply = roots.launched("root-apply").await;
    (roots, n, apply)
}

/// Every root of `names` is held by PR `n`.
fn held(roots: &Roots, n: u64, names: &[&str]) {
    let names_of = roots.stand.google.names("store").into_iter();
    let locks: Vec<String> = names_of.filter(|k| k.starts_with(ROOT_LOCKS)).collect();
    let locks = roots.stored(&locks[0]);
    for root in names {
        let hold = &locks["roots"][root]["hold"];
        assert_eq!(hold["pr"], format!("{PLATFORM}#{n}"), "{root}");
    }
}

/// Plans and applies what PR `n` has due: every root of it applied.
async fn applied(roots: &Roots, n: u64) {
    let plan = roots.launched("root-run").await;
    assert_eq!(roots.run(&plan).await, Ok(true));
    roots.pass().await;
    roots.apply(&roots.set(n)).await;
    let apply = roots.launched("root-apply").await;
    assert_eq!(roots.run(&apply).await, Ok(true));
    roots.pass().await;
    let states = ["network: applied", "dns: applied"];
    assert_eq!(roots.states(n).await, states);
    assert!(roots.record(n).approved.unwrap().merged);
    for root in ["network", "dns"] {
        assert_eq!(roots.lock(root), None);
    }
}

/// Killed in its second root: the lock on that root is there through every
/// pass and a drift plan, which skips what is held, until the unlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_interrupted_during_a_root_is_planned_and_applied_after_its_unlock() {
    let (roots, n, apply) = applying().await;
    roots.killed_in(&apply, "apply dns").await;
    let left = roots.lock("dns").unwrap();
    assert_eq!(left.1, owner(&apply));
    roots.stale();
    roots.pass().await;
    let states = ["network: applied", "dns: apply_interrupted"];
    assert_eq!(roots.states(n).await, states);
    let reply = roots.reply(n).await;
    assert!(reply.contains("**apply interrupted**"), "{reply}");
    held(&roots, n, &["network", "dns"]);

    let plans = roots.executions("root-run").len();
    roots.rest("POST", "/v1/drift-plans", APPROVER).await;
    let ran = roots.tofu().ran().len();
    let drift = roots.executions("drift-run").pop().unwrap();
    assert_eq!(roots.run(&drift).await, Ok(true));
    let drifted = roots.tofu().ran()[ran..].to_vec();
    assert!(drifted.iter().all(|r| r.root() == "app"), "{drifted:#?}");
    roots.pass().await;
    assert_eq!(roots.executions("root-run").len(), plans);
    assert_eq!(roots.lock("dns"), Some(left));

    let unlocked = roots.unlock("dns").await;
    assert_eq!(unlocked["replanned"], true, "{unlocked}");
    applied(&roots, n).await;
}

/// Killed in its first root, and between its roots, where it held no lock.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_interrupted_in_the_first_root_goes_on_after_the_unlocks() {
    killed(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_interrupted_between_its_roots_goes_on_after_the_unlock() {
    killed(false).await;
}

/// Killed `within` its first root, or after it; unlocked, then applied.
async fn killed(within: bool) {
    let (roots, n, apply) = applying().await;
    let unlocked: &[&str] = if within {
        roots.killed_in(&apply, "apply network").await;
        &["network", "dns"]
    } else {
        roots.killed_at(&apply, "between-root-applies").await;
        &["dns"]
    };
    roots.stale();
    roots.pass().await;
    for root in unlocked {
        let reads = format!("{root}: apply_interrupted");
        assert!(roots.states(n).await.contains(&reads));
    }
    held(&roots, n, &["network", "dns"]);
    let left = roots.lock("network");
    assert_eq!(left.is_some(), within);
    assert_eq!(roots.lock("dns"), None);
    for root in unlocked {
        roots.unlock(root).await;
    }
    assert_eq!(roots.lock("network"), left);
    applied(&roots, n).await;
}
