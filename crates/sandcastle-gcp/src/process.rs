//! The identity of a `serve` or `sandcastle reconcile` process, and its
//! liveness as a record of the Store.
//!
//! On Cloud Run no process id names a process across instances, so each
//! start takes a random `process.<32 hex>`: a restart in the same revision is
//! another identity. It holds claims (launches, replies, sweeps) as `Ops.me`;
//! a successor takes them over once the holder is dead, through the core's
//! unchanged paths. Its liveness is a lease, `processes/<32 hex>` =
//! `{"expires": <seconds>}`, renewed every [`RENEW`] ([`Process::keep`]) and
//! before a request takes any claim ([`Process::awake`]: a process whose CPU
//! was frozen between requests renewed nothing), lasting [`TTL`]: an ended
//! process is dead once its record expires. No Cloud Run execution
//! name holds a dot, so the two kinds of id never meet.

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::Context;
use sandcastle_core::{
    clock::Clock,
    receipts::new_request_id,
    store::{Store, StoreError},
};
use serde::Deserialize;

/// What every process identity starts with.
pub const PREFIX: &str = "process.";
/// How often a process renews its record.
pub const RENEW: Duration = Duration::from_secs(30);
/// How long a record keeps its process alive after its last renewal.
pub const TTL: Duration = Duration::from_secs(90);
/// Where the records are, by the identity's hex.
pub(crate) const RECORDS: &str = "processes/";

#[derive(Deserialize)]
pub(crate) struct Record {
    /// Seconds since the Unix epoch.
    expires: u64,
}

pub struct Process {
    id: String,
    store: Arc<dyn Store>,
    clock: Arc<dyn Clock>,
    /// When this process last renewed its record, by the clock.
    renewed: Mutex<Duration>,
}

impl Process {
    /// A new identity, its record written; removes the records already
    /// expired (absent and expired read alike, so their removal is safe).
    ///
    /// # Errors
    ///
    /// When no random id can be made or the Store fails.
    pub fn begin(store: Arc<dyn Store>, clock: Arc<dyn Clock>) -> anyhow::Result<Self> {
        let now = clock.now();
        for key in store.list(RECORDS)? {
            let Some(record) = store.get(&key)? else {
                continue;
            };
            if !lives(&record.value, now)? {
                // Another process removed or renewed it meanwhile: either is fine.
                match store.delete(&key, record.generation) {
                    Ok(()) | Err(StoreError::Conflict(_)) => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        let process = Self {
            id: format!("{PREFIX}{}", new_request_id()?),
            store,
            clock,
            renewed: Mutex::default(),
        };
        process.renew()?;
        Ok(process)
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Writes the record to expire [`TTL`] from now; a record removed as
    /// expired meanwhile is written again. A record that changed between
    /// its read and its write (another renewal of this process, a sweep
    /// removing it) is read again and written again.
    ///
    /// # Errors
    ///
    /// When the Store fails.
    pub fn renew(&self) -> Result<(), StoreError> {
        let key = record_key(&self.id);
        loop {
            let generation = self.store.get(&key)?.map_or(0, |r| r.generation);
            let now = self.clock.now();
            let value = serde_json::json!({ "expires": (now + TTL).as_secs() }).to_string();
            match self.store.put(&key, value.as_bytes(), generation) {
                Ok(_) => {
                    let mut renewed = self.renewed.lock().unwrap_or_else(PoisonError::into_inner);
                    *renewed = (*renewed).max(now);
                    drop(renewed);
                    return Ok(());
                }
                Err(StoreError::Conflict(_)) => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// Renews the record unless this process did within [`RENEW`] (it then
    /// has a minute left): called before a request takes any claim.
    ///
    /// # Errors
    ///
    /// When the Store fails.
    pub fn awake(&self) -> Result<(), StoreError> {
        let renewed = *self.renewed.lock().unwrap_or_else(PoisonError::into_inner);
        if self.clock.now() < renewed + RENEW {
            return Ok(());
        }
        self.renew()
    }

    /// Renews the record every [`RENEW`], forever; a failed renewal is
    /// printed and tried again at the next one (two more fit in [`TTL`]).
    pub async fn keep(&self) {
        loop {
            self.clock.sleep(RENEW).await;
            if let Err(e) = self.renew() {
                eprintln!("renewing the record of {}: {e}", self.id);
            }
        }
    }
}

/// Whether the process `id` lives: its record is present and `now <
/// expires`; absent is dead.
///
/// # Errors
///
/// When the Store fails or the record is unreadable.
pub fn alive(store: &dyn Store, clock: &dyn Clock, id: &str) -> anyhow::Result<bool> {
    let Some(record) = store.get(&record_key(id))? else {
        return Ok(false);
    };
    lives(&record.value, clock.now())
}

fn record_key(id: &str) -> String {
    format!("{RECORDS}{}", id.strip_prefix(PREFIX).unwrap_or(id))
}

fn lives(value: &[u8], now: Duration) -> anyhow::Result<bool> {
    let record: Record = serde_json::from_slice(value).context("a process record")?;
    Ok(now < Duration::from_secs(record.expires))
}
