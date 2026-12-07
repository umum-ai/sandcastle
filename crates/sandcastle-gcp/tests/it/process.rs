//! A process lives while its record is renewed, and dies `TTL` after the
//! last renewal; a new process clears the records already expired.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::{Clock, ManualClock},
    store::{MemStore, Store},
};
use sandcastle_gcp::process::{PREFIX, Process, RENEW, TTL, alive};

fn world() -> (Arc<MemStore>, Arc<ManualClock>) {
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    (Arc::new(MemStore::default()), clock)
}

#[tokio::test]
async fn a_process_lives_until_ttl_after_its_last_renewal() {
    let (store, clock) = world();
    let process = Process::begin(store.clone(), clock.clone()).unwrap();
    let id = process.id();
    assert!(
        id.starts_with(PREFIX) && id.len() == PREFIX.len() + 32,
        "{id}"
    );
    assert!(alive(&*store, &*clock, id).unwrap());

    clock.advance(Duration::from_mins(1));
    process.renew().unwrap();
    clock.advance(TTL.saturating_sub(Duration::from_secs(1)));
    assert!(alive(&*store, &*clock, id).unwrap());
    clock.advance(Duration::from_secs(1));
    assert!(!alive(&*store, &*clock, id).unwrap());

    // `keep` renews every RENEW: alive again, for TTL from that renewal
    let process = Arc::new(process);
    let keeping = tokio::spawn({
        let process = process.clone();
        async move { process.keep().await }
    });
    clock.until_sleeping(1).await;
    clock.advance(RENEW);
    clock.until_sleeping(1).await;
    assert!(alive(&*store, &*clock, process.id()).unwrap());
    clock.advance(TTL.saturating_sub(Duration::from_secs(1)));
    keeping.abort();
    assert!(alive(&*store, &*clock, process.id()).unwrap());
    clock.advance(Duration::from_secs(1));
    assert!(!alive(&*store, &*clock, process.id()).unwrap());
}

#[test]
fn an_unknown_process_is_dead_and_each_start_is_another() {
    let (store, clock) = world();
    assert!(!alive(&*store, &*clock, "process.0123456789abcdef0123456789abcdef").unwrap());
    let a = Process::begin(store.clone(), clock.clone()).unwrap();
    let b = Process::begin(store, clock).unwrap();
    assert_ne!(a.id(), b.id());
}

#[test]
fn begin_removes_the_expired_records_only() {
    let (store, clock) = world();
    let old = Process::begin(store.clone(), clock.clone()).unwrap();
    clock.advance(Duration::from_secs(50));
    let young = Process::begin(store.clone(), clock.clone()).unwrap();
    clock.advance(Duration::from_secs(50));
    let new = Process::begin(store.clone(), clock.clone()).unwrap();
    let key = |p: &Process| format!("processes/{}", &p.id()[PREFIX.len()..]);
    let mut kept = vec![key(&young), key(&new)];
    kept.sort();
    assert_eq!(store.list("processes/").unwrap(), kept);
    assert!(!alive(&*store, &*clock, old.id()).unwrap());
    assert!(alive(&*store, &*clock, young.id()).unwrap());
    // the record of `young` holds when its TTL ends
    let record = store.get(&key(&young)).unwrap().unwrap();
    let expires = (clock.now() + TTL).as_secs() - 50;
    assert_eq!(
        record.value,
        format!("{{\"expires\":{expires}}}").into_bytes()
    );
}
