//! A process lives while its record is renewed, and dies `TTL` after the
//! last renewal; a new process clears the records already expired.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use sandcastle_core::{
    clock::{Clock, ManualClock},
    store::{MemStore, Store, StoreError, Versioned},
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
fn awake_renews_unless_renewed_within_renew() {
    let (store, clock) = world();
    let process = Process::begin(store.clone(), clock.clone()).unwrap();
    let key = format!("processes/{}", &process.id()[PREFIX.len()..]);
    let generation = || store.get(&key).unwrap().unwrap().generation;
    let first = generation();
    clock.advance(RENEW.saturating_sub(Duration::from_secs(1)));
    process.awake().unwrap();
    assert_eq!(generation(), first, "renewed within RENEW: nothing written");

    // a CPU frozen past the TTL: dead, until a request wakes it
    clock.advance(TTL);
    assert!(!alive(&*store, &*clock, process.id()).unwrap());
    process.awake().unwrap();
    assert!(alive(&*store, &*clock, process.id()).unwrap());
    clock.advance(TTL.saturating_sub(Duration::from_secs(1)));
    assert!(alive(&*store, &*clock, process.id()).unwrap());
}

/// A Store on which another writer puts each record once between this
/// one's read of it and its write: the write then conflicts.
#[derive(Default)]
struct Racing {
    inner: MemStore,
    raced: AtomicBool,
}

impl Store for Racing {
    fn get(&self, key: &str) -> Result<Option<Versioned>, StoreError> {
        self.inner.get(key)
    }
    fn put(&self, key: &str, value: &[u8], if_generation: u64) -> Result<u64, StoreError> {
        if !self.raced.swap(true, Ordering::SeqCst) {
            self.inner.put(key, value, if_generation)?;
        }
        self.inner.put(key, value, if_generation)
    }
    fn delete(&self, key: &str, if_generation: u64) -> Result<(), StoreError> {
        self.inner.delete(key, if_generation)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>, StoreError> {
        self.inner.list(prefix)
    }
}

#[test]
fn a_renewal_racing_another_reads_again_and_succeeds() {
    let (_, clock) = world();
    let store = Arc::new(Racing::default());
    let process = Process::begin(store.clone(), clock.clone()).unwrap();
    assert!(store.raced.load(Ordering::SeqCst));
    assert!(alive(&*store, &*clock, process.id()).unwrap());
    store.raced.store(false, Ordering::SeqCst);
    clock.advance(TTL);
    process.renew().unwrap();
    assert!(alive(&*store, &*clock, process.id()).unwrap());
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
