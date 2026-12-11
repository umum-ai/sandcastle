//! What an apply run recorded counts only with the service's admission of
//! that PR, set and roots (engineering/roots.md#apply-admission): outcomes no
//! approver's admission names are none, and admitted ones count on once the
//! hold their admission took ended.

use sandcastle_core::{
    roots::{ApplyState, ApplyView, Outcomes, RootApply, apply_read, keys},
    store::Store as _,
};

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{AGENT, applied, applies, apply_start, offered, planned, shows};
use holding::holder;
use merge_advance::{applied_both, update_refs};
use planning::{APPROVER, NET_APP, NET_DNS, approved, published, run};
use status::{states, status};
use unlock::rest_unlock;

fn all_applied(roots: &[&str]) -> Vec<RootApply> {
    (roots.iter())
        .map(|root| RootApply {
            root: (*root).into(),
            state: ApplyState::Applied,
            excerpt: "applied by nobody".into(),
            link: "https://elsewhere.example/".into(),
        })
        .collect()
}

/// Outcomes of `set` under `key`, as whoever runs as the roots' runs could
/// write them.
fn stray(w: &RootsWorld, set: &str, key: &str) {
    let outcomes = Outcomes {
        key: key.into(),
        execution: Some("apply-stray".into()),
        renewed: None,
        roots: all_applied(&["dns", "network"]),
        ended: true,
    };
    let value = serde_json::to_vec(&outcomes).unwrap();
    let key = format!("{}{set}", keys::APPLY_RUNS);
    w.h.store.put(&key, &value, 0).unwrap();
}

/// Nothing of `set` counts as applied over two passes: the reply offers its
/// apply, every root reads planned and the base stays.
async fn still_offered(w: &RootsWorld, n: u64, set: &str, base: &str) {
    for _ in 0..2 {
        let body = published(w, n).await;
        assert_eq!(offered(&body), [set], "{body}");
        assert!(!body.contains("applied by nobody"), "{body}");
    }
    let (code, read) = status(w, AGENT, n).await;
    assert_eq!(code, 200, "{read}");
    assert!(states(&read).iter().all(|(_, s)| s == "planned"), "{read}");
    assert!(apply_read(&*w.h.store, set).unwrap().is_none());
    assert_eq!((w.main().await, update_refs(w).await), (base.to_owned(), 0));
}

#[tokio::test]
async fn roots_admission_outcomes_without_one_do_not_count() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    let base = w.main().await;
    stray(&w, &set, "no-start");
    still_offered(&w, n, &set, &base).await;
    assert!(plans.applies().is_empty());

    // the approver's apply runs over them and counts
    let body = applied(&mut w, n, &set, &plans).await;
    assert!(shows(&body, "network", "applied") && shows(&body, "dns", "applied"));
    assert!(!body.contains("applied by nobody"), "{body}");
    assert_eq!((applies(&w).len(), plans.applies().len()), (1, 2));
}

/// A saved set that says itself applied is published as not.
#[tokio::test]
async fn roots_admission_a_set_saved_as_applied_is_not() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    let (n, _, start) = approved(&mut w, NET_DNS.name).await;
    let base = w.main().await;
    let set = run(&w, &start, &plans).await.unwrap();
    let key = format!("{}{set}", keys::PLAN_SETS);
    let saved = w.h.store.get(&key).unwrap().unwrap();
    let mut forged: sandcastle_core::roots::PlanSet = serde_json::from_slice(&saved.value).unwrap();
    forged.apply = Some(ApplyView {
        by: "demo-approver".into(),
        roots: all_applied(&["dns", "network"]),
    });
    let value = serde_json::to_vec(&forged).unwrap();
    w.h.store.put(&key, &value, saved.generation).unwrap();
    still_offered(&w, n, &set, &base).await;
}

#[tokio::test]
async fn roots_admission_outlives_the_hold_an_unlock_ends() {
    let mut w = RootsWorld::new(&[NET_DNS]).await;
    let plans = FakePlans::new();
    plans.apply_fails.lock().unwrap().push("roots/dns".into());
    let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
    applied(&mut w, n, &set, &plans).await;
    let (code, unlocked) = rest_unlock(&w, APPROVER, "network", None).await;
    assert_eq!(code, 200, "{unlocked}");
    assert_eq!(holder(&w, "network"), None);
    let body = published(&w, n).await;
    assert!(shows(&body, "network", "applied"), "{body}");
    assert!(shows(&body, "dns", "**apply failed**"), "{body}");
    let (_, apply) = apply_read(&*w.h.store, &set).unwrap().expect("its apply");
    assert_eq!(apply.roots[1].state, ApplyState::Applied, "{apply:?}");
}

#[tokio::test]
async fn roots_admission_outlives_the_hold_a_merge_ends() {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let plans = FakePlans::new();
    let (n, sets, base) = applied_both(&mut w, &plans).await;
    published(&w, n).await;
    let body = published(&w, n).await;
    assert_ne!(w.main().await, base);
    for (root, set) in ["network", "app"].into_iter().zip(&sets) {
        assert_eq!(holder(&w, root), None);
        assert!(shows(&body, root, "applied"), "{body}");
        assert!(apply_read(&*w.h.store, set).unwrap().is_some());
        assert_eq!(apply_start(&w, set).run, *set);
    }
    assert_eq!(w.pull(n).await["merged"], true, "{PLATFORM}#{n}");
}
