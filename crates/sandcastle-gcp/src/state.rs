//! The `StateBackend` on the state bucket.
//!
//! Sandcastle's record of the lock on each staging's state is at the object
//! where `OpenTofu`'s `gcs` backend writes its own lock,
//! `<name>/default.tflock` (prefix `<name>`, workspace `default`).
//!
//! Every tofu command Sandcastle runs has `-lock=false`, so this record is
//! the one lock on a state. Why not a second object beside a live native
//! lock: an execution killed mid-apply would leave the native lock, failing
//! every later apply with nobody to `force-unlock` it, while its Sandcastle
//! record is released by generation by the next start. And at the native
//! object, a hand-run `tofu` (locking on) is refused by Sandcastle's record,
//! and one that holds the lock is what [`GcsState::lock`] reads as another
//! writer's. A take writes only while the object is absent
//! (`ifGenerationMatch=0`), a release deletes it only at the generation read.
//!
//! The record has the shape of `OpenTofu`'s own lock info, so that a refused
//! `tofu` prints who holds it: `{"ID": <16 hex>, "Who": <holder>,
//! "Operation": "sandcastle", "Created": <RFC 3339>}`. A record of another
//! shape is another writer's: its `ID`, else its generation in decimal; its
//! `Who`, else `unknown`.

use std::{fmt::Write as _, sync::Arc};

use async_trait::async_trait;
use sandcastle_core::{
    clock::Clock,
    providers::{StateBackend, StateLock, Took},
    staging::rfc3339,
    store::{Store, StoreError},
};
use serde_json::Value;

/// Where the record of `name` is: the native lock's object. Were native
/// locking ever needed on, the fallback is the one change of this constant
/// to `sandcastle.lock`.
pub const LOCK_OBJECT: &str = "default.tflock";

pub struct GcsState {
    /// The Store of the state bucket.
    pub objects: Arc<dyn Store>,
    /// The `Created` time of a record.
    pub clock: Arc<dyn Clock>,
}

/// The record's key of the staging `name`.
#[must_use]
pub fn lock_key(name: &str) -> String {
    format!("{name}/{LOCK_OBJECT}")
}

/// 16 hex of the system's random source.
fn random_id() -> anyhow::Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("random id: {e}"))?;
    Ok(bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    }))
}

#[async_trait]
impl StateBackend for GcsState {
    async fn lock(&self, name: &str) -> anyhow::Result<Option<StateLock>> {
        let Some(found) = self.objects.get(&lock_key(name))? else {
            return Ok(None);
        };
        let record: Value = serde_json::from_slice(&found.value).unwrap_or_default();
        let field = |key: &str| record.get(key).and_then(Value::as_str).map(str::to_owned);
        Ok(Some(StateLock {
            id: field("ID").unwrap_or_else(|| found.generation.to_string()),
            generation: found.generation,
            holder: field("Who").unwrap_or_else(|| "unknown".into()),
        }))
    }

    async fn take(&self, name: &str, holder: &str) -> anyhow::Result<Took> {
        let key = lock_key(name);
        loop {
            let id = random_id()?;
            let record = serde_json::json!({
                "ID": id, "Who": holder, "Operation": "sandcastle",
                "Created": rfc3339(self.clock.now()),
            });
            match self.objects.put(&key, record.to_string().as_bytes(), 0) {
                Ok(generation) => {
                    let holder = holder.into();
                    return Ok(Took::Mine(StateLock {
                        id,
                        generation,
                        holder,
                    }));
                }
                Err(StoreError::Conflict(_)) => {
                    // gone between the write and the read: try again
                    if let Some(found) = self.lock(name).await? {
                        return Ok(Took::Held(found));
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    async fn release(&self, name: &str, generation: u64) -> anyhow::Result<bool> {
        match self.objects.delete(&lock_key(name), generation) {
            Ok(()) => Ok(true),
            Err(StoreError::Conflict(_)) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
}
