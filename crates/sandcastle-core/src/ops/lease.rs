//! The lease of a converge execution: taken, held as it moves on to a newer
//! seq, released when its GitHub access does not cover the seq.

use tokio::task::JoinSet;

use crate::{
    clock::Clock,
    events,
    staging::{Journal, StagingError, rfc3339},
    store::{Store, StoreError, faulted},
};

use super::{
    Converge,
    admission::{holds, reads},
    journal::{put, update},
    read,
};

impl Converge {
    /// Whether this execution's GitHub access does not cover the seq of
    /// `journal` (its token was minted for another config's repositories);
    /// then its lease is released, before `enter` counts a start: the seq
    /// stays converging, and the next pass launches an execution of its own
    /// for it.
    pub(super) fn uncovered(&self, name: &str, journal: &Journal) -> anyhow::Result<bool> {
        if self.github.covers(&reads(journal)?) {
            return Ok(false);
        }
        let me = self.execution.as_str();
        update(&*self.store, name, |j| {
            if holds(j, me) {
                j.lease = None;
            }
        })?;
        Ok(true)
    }

    /// The journal of `name` with this execution holding the lease of its
    /// start `launched`, recorded and its start logged. Only the start the
    /// lease names by its launch key takes it, in a write conditional on the
    /// generation read: any other (a start counted dead and replaced, run
    /// late) returns before it writes anything.
    pub(super) fn hold(&self, name: &str, launched: u64) -> anyhow::Result<Journal> {
        let store = &*self.store;
        let me = self.execution.as_str();
        Ok(loop {
            let Some((generation, mut journal)) = read(store, name)? else {
                anyhow::bail!("no staging {name}");
            };
            let Some(lease) = journal.lease.as_mut() else {
                anyhow::bail!("staging {name}: no execution of seq {launched} was launched");
            };
            if lease.key != self.launch {
                anyhow::bail!(
                    "staging {name}: launched as {}, and the lease is of the launch {}: this start was replaced",
                    self.launch,
                    lease.key
                );
            }
            let (seq, start, by) = (lease.seq, lease.start, lease.by.clone());
            match &lease.holder {
                Some(holder) if holder == me && !self.renews => {}
                Some(holder) if holder != me => {
                    anyhow::bail!("staging {name}: the execution {holder} holds the lease")
                }
                // taken, or recorded by its launcher: renewed from now on
                _ => {
                    lease.holder = Some(me.into());
                    if self.renews {
                        lease.renewed = Some(self.clock.now().as_secs());
                    }
                    if !put(store, name, &journal, generation)? {
                        continue;
                    }
                }
            }
            // Its launcher recorded it and may have died before logging it.
            events::started(store, name, seq, start, &by, &rfc3339(self.clock.now()))?;
            break journal;
        })
    }

    /// The renewals of the lease of `name`, in a task of their own, so that
    /// a call to the Store that blocks this execution's holds none of them
    /// up: it ends once this execution holds the lease no more.
    pub(super) fn renewing(&self, name: &str) -> JoinSet<()> {
        let (store, clock) = (self.store.clone(), self.clock.clone());
        let (me, name) = (self.execution.clone(), name.to_owned());
        let mut renewing = JoinSet::new();
        renewing.spawn(async move {
            loop {
                clock.sleep(super::LEASE_RENEW).await;
                match renew(&*store, &*clock, &me, &name) {
                    Ok(true) => {}
                    Ok(false) => break,
                    // a renewal the Store fails is tried again; the lease
                    // stays this execution's until the window passes
                    Err(e) => eprintln!("staging {name}: renewing the lease: {e}"),
                }
            }
        });
        renewing
    }

    /// What this execution leaves in the lease of `name` it still holds, as
    /// it exits on `e` without its terminal write: no renewal any more, so
    /// that the next pass counts it dead at once, and the fault of the Store
    /// it ended on.
    pub(super) fn crashed(&self, name: &str, e: &anyhow::Error) -> Result<(), StoreError> {
        let store = &*self.store;
        let fault = faulted(e).map(ToString::to_string);
        if fault.is_none() && !self.renews {
            return Ok(());
        }
        loop {
            let Some((generation, mut journal)) = read(store, name)? else {
                return Ok(());
            };
            if !holds(&journal, &self.execution) {
                return Ok(());
            }
            let lease = journal.lease.as_mut().expect("held");
            (lease.renewed, lease.fault) = (None, fault.clone());
            if put(store, name, &journal, generation)? {
                return Ok(());
            }
        }
    }

    /// Counts this execution, which holds the lease, as the first start of
    /// `seq` when it moves on to it: a seq's starts begin with the execution
    /// that first converges it. `false` when it holds the lease no more.
    pub(super) fn enter(&self, name: &str, seq: u64) -> Result<bool, StoreError> {
        let store = &*self.store;
        loop {
            let Some((generation, mut journal)) = read(store, name)? else {
                return Ok(false);
            };
            if !holds(&journal, &self.execution) {
                return Ok(false);
            }
            let lease = journal.lease.as_mut().expect("held");
            if lease.seq == seq {
                return Ok(true);
            }
            let by = format!(
                "the execution {} of seq {}, moving on",
                self.execution, lease.seq
            );
            (lease.seq, lease.start, lease.by) = (seq, 1, by.clone());
            lease.first = self.clock.now();
            if put(store, name, &journal, generation)? {
                events::started(store, name, seq, 1, &by, &rfc3339(self.clock.now()))?;
                return Ok(true);
            }
        }
    }
}

/// Renews the lease of `name` while the execution `me` holds it, in a write
/// conditional on the generation read: `false` once it holds it no more (a
/// pass counted it dead, or its seq ended).
fn renew(store: &dyn Store, clock: &dyn Clock, me: &str, name: &str) -> Result<bool, StoreError> {
    loop {
        let Some((generation, mut journal)) = read(store, name)? else {
            return Ok(false);
        };
        if !holds(&journal, me) {
            return Ok(false);
        }
        let lease = journal.lease.as_mut().expect("held");
        lease.renewed = Some(clock.now().as_secs());
        if put(store, name, &journal, generation)? {
            return Ok(true);
        }
    }
}

/// The end of a run whose seq failed once GitHub refused the execution's
/// token: a crash, the seq not failed; the next pass starts it again, with a
/// token minted anew.
pub(super) fn crash(name: &str, seq: u64, failure: &StagingError) -> anyhow::Error {
    let message = &failure.message;
    anyhow::anyhow!("staging {name} seq {seq}: GitHub refused this execution's token: {message}")
}
