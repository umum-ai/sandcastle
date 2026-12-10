//! The backend locks dead starts of Sandcastle left on the states of
//! long-lived roots, released by the next run that is to use the root.
//!
//! The place is the tool's own word: `init` writes the backend, as it
//! resolved it from the root's code, into its data directory before it opens
//! the state, also when it then fails on a lock. Only the `gcs` backend's
//! lock is looked at, the object `default.tflock` under the prefix, in which
//! the tool wrote who took it ([`sandcastle_core::roots::lock_owner`]), and
//! it is deleted only at the generation read.

use std::{path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use sandcastle_core::{
    clock::Clock,
    providers::{Executor, LeftLocks, PlanRequest},
    roots::{LockOwner, lock_owner},
    store::{Store, StoreError},
};
use serde_json::Value;

use crate::{credentials::Credentials, storage::GcsStore};

/// How long a lock of a start not shown dead is waited for: longer than a
/// start killed just now counts alive ([`sandcastle_core::ops::LEASE_LIVENESS`]).
pub const LOCK_WAIT: Duration = Duration::from_mins(3);
/// How often it is looked at meanwhile.
pub const LOCK_POLL: Duration = Duration::from_secs(5);

pub struct RootLocks {
    /// Cloud Storage's JSON API ([`crate::Endpoints::storage`]).
    pub base: String,
    pub credentials: Arc<Credentials>,
    /// The instance's Store: the starts' marks and records, the unlocks.
    pub store: Arc<dyn Store>,
    pub executor: Arc<dyn Executor>,
    pub clock: Arc<dyn Clock>,
}

/// The bucket and the lock object of the `gcs` backend `init` wrote down in
/// the data directory `data`; `None` for another kind or none.
fn lock_object(data: &Path) -> Option<(String, String)> {
    let written = std::fs::read(data.join("terraform.tfstate")).ok()?;
    let written: Value = serde_json::from_slice(&written).ok()?;
    let backend = &written["backend"];
    if backend["type"] != "gcs" {
        return None;
    }
    let bucket = backend["config"]["bucket"].as_str()?;
    let prefix = backend["config"]["prefix"].as_str().unwrap_or_default();
    Some((bucket.into(), object(prefix)))
}

/// The lock of the default workspace under `prefix`, its path joined as the
/// backend joins it (Go's `path.Join`, the leading `/` dropped).
fn object(prefix: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in prefix.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.push("default.tflock");
    parts.join("/")
}

impl RootLocks {
    /// Whose the lock of the bytes `lock` is. One not told, for an error, is
    /// not shown to be a dead start's.
    async fn owner(&self, request: &PlanRequest, lock: &[u8]) -> LockOwner {
        let lock: Value = serde_json::from_slice(lock).unwrap_or_default();
        let who = lock["Who"].as_str().unwrap_or_default();
        let of = (&*self.store, &*self.executor, &*self.clock);
        let owner = lock_owner(of, (&request.repo, &request.root), who).await;
        owner.unwrap_or_else(|e| {
            eprintln!("the lock of {who} on the state of {}: {e}", request.root);
            LockOwner::Living
        })
    }
}

#[async_trait]
impl LeftLocks for RootLocks {
    async fn free(&self, request: &PlanRequest, data: &Path, wait: bool) -> bool {
        let Some((bucket, object)) = lock_object(data) else {
            return false;
        };
        let objects = GcsStore::new(&self.base, &bucket, self.credentials.clone());
        let shown = format!("gs://{bucket}/{object}");
        let end = self.clock.now() + LOCK_WAIT;
        loop {
            let lock = match objects.read(&object) {
                Ok(Some(lock)) => lock,
                Ok(None) => return true,
                Err(e) => {
                    eprintln!("the lock {shown}: {e}");
                    return false;
                }
            };
            match self.owner(request, &lock.value).await {
                LockOwner::Kept => return false,
                LockOwner::Living => {}
                LockOwner::Dead => match objects.remove(&object, lock.generation) {
                    Ok(()) => {
                        eprintln!("released the lock {shown} of a dead run of Sandcastle");
                        return true;
                    }
                    // gone, or another's by now: judged by itself
                    Err(StoreError::Conflict(_)) => continue,
                    Err(e) => eprintln!("releasing the lock {shown}: {e}"),
                },
            }
            if !wait || self.clock.now() >= end {
                return false;
            }
            self.clock.sleep(LOCK_POLL).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_is_where_the_backend_keeps_it() {
        for (prefix, lock) in [
            ("", "default.tflock"),
            ("/", "default.tflock"),
            ("net", "net/default.tflock"),
            ("/env=prod//net/", "env=prod/net/default.tflock"),
            ("a/./b/../net", "a/net/default.tflock"),
        ] {
            assert_eq!(object(prefix), lock, "{prefix:?}");
        }
    }

    #[test]
    fn only_a_gcs_backend_written_down_names_a_lock() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(lock_object(dir.path()), None);
        let write = |text: &str| {
            std::fs::write(dir.path().join("terraform.tfstate"), text).unwrap();
            lock_object(dir.path())
        };
        let gcs = r#"{"version": 3, "backend": {"type": "gcs",
            "config": {"bucket": "b", "prefix": null, "encryption_key": null}, "hash": 1}}"#;
        assert_eq!(write(gcs), Some(("b".into(), "default.tflock".into())));
        assert_eq!(write(&gcs.replace("\"gcs\"", "\"s3\"")), None);
        assert_eq!(write("{}"), None);
        assert_eq!(write("no json"), None);
    }
}
