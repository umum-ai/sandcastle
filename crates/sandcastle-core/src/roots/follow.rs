//! The ends of the runs a PR's roots and the drift plan take, followed by
//! `serve`'s background loop without a pass.
//!
//! A pass names each root run, apply run and drift run it starts or finds
//! unfinished, whatever process started it ([`Ops::follow`]). While any is
//! named, the loop asks every [`WATCH`] on the clock whether one ended (its
//! record says so, or the `Executor` reports it dead), reading those
//! records alone, and runs a pass once one did. A dead run whose pass could
//! not act on it (GitHub down) asks for no other pass: the next one by the
//! interval takes it up. With none named nothing is asked.

use std::{
    collections::BTreeMap,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    ops::{OpError, Ops},
    store::{Store, StoreError},
};

use super::{
    ROOT_PRS,
    apply::{apply_read, outcomes_read},
    drift_plan::drift_run_read,
    keys::{ROOT_DRIFT, ROOT_LOCKS},
    run::{run_read, saved_set},
};

/// How often the runs followed are asked whether they ended.
pub const WATCH: Duration = Duration::from_secs(2);

/// The kinds of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Run {
    Plan,
    Apply,
    Drift,
}

/// The runs followed: the launch key of the start seen of each, and whether
/// a pass was asked for its death already.
pub type Followed = Mutex<BTreeMap<(Run, String), (String, bool)>>;

enum Stands {
    Runs,
    Ended,
    Dead,
}

/// Whether the execution `me` took the lease of the run `id`.
///
/// So it ended with an outcome or a failure for a pass to see; a container
/// that started too late took none.
///
/// # Errors
///
/// When the Store fails or the run's record does not parse.
pub fn led(store: &dyn Store, run: Run, id: &str, me: &str) -> Result<bool, StoreError> {
    let holder = match run {
        Run::Plan => run_read(store, id)?.and_then(|(_, r)| r.execution),
        Run::Apply => outcomes_read(store, id)?.1.and_then(|o| o.execution),
        Run::Drift => (drift_run_read(store)?.1)
            .filter(|r| r.id == id)
            .and_then(|r| r.execution),
    };
    Ok(holder.as_deref() == Some(me))
}

impl Ops {
    /// Follows the unfinished run `id`, its start `key`, to its end.
    pub(super) fn follow(&self, run: Run, id: &str, key: &str) {
        let mut followed = self.followed();
        let seen = followed.entry((run, id.to_owned())).or_default();
        if seen.0 != key {
            *seen = (key.to_owned(), false);
        }
        drop(followed);
    }

    fn followed(&self) -> std::sync::MutexGuard<'_, BTreeMap<(Run, String), (String, bool)>> {
        // each write of it is whole
        (self.followed.lock()).unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks every [`WATCH`] whether a run followed ended, and tells the
    /// background loop to run a pass when one did. It never returns.
    pub(crate) async fn watch_runs(&self) {
        loop {
            if self.followed().values().all(|(_, dead)| *dead) {
                std::future::pending::<()>().await;
            }
            self.clock.sleep(WATCH).await;
            let runs: Vec<_> = (self.followed().iter())
                .filter(|(_, (_, dead))| !dead)
                .map(|((run, id), (key, _))| (*run, id.clone(), key.clone()))
                .collect();
            for (run, id, key) in runs {
                let stands = match self.stands(run, &id, &key).await {
                    Ok(stands) => stands,
                    Err(e) => {
                        eprintln!("the run {id} of roots: {e}");
                        continue;
                    }
                };
                let mut followed = self.followed();
                match stands {
                    Stands::Runs => continue,
                    Stands::Ended => drop(followed.remove(&(run, id))),
                    Stands::Dead => drop(followed.insert((run, id), (key, true))),
                }
                drop(followed);
                self.merge_due.notify_one();
            }
        }
    }

    /// Where the start `key` of the run `id` stands.
    async fn stands(&self, run: Run, id: &str, key: &str) -> Result<Stands, OpError> {
        let store = &*self.store;
        // a record gone, or naming another start, is a pass's to look at
        let dead = match run {
            Run::Plan => match run_read(store, id)?.map(|(_, r)| r) {
                Some(r)
                    if r.key == key
                        && r.set.is_none()
                        && r.failed.is_none()
                        && saved_set(store, id)?.is_none() =>
                {
                    self.plan_dead(&r).await?
                }
                _ => return Ok(Stands::Ended),
            },
            Run::Apply => match apply_read(store, id)?.map(|(_, a)| a) {
                Some(a) if !a.ended => self.apply_dead(&a).await?,
                _ => return Ok(Stands::Ended),
            },
            Run::Drift => match drift_run_read(store)?.1 {
                Some(r) if r.id == id && !r.ended => self.drift_dead(&r).await?,
                _ => return Ok(Stands::Ended),
            },
        };
        Ok(if dead { Stands::Dead } else { Stands::Runs })
    }

    /// What the passes have made of the roots: the PRs' records, the holds
    /// and the drift. A pass that changed it may have made another step
    /// possible (a hold ended, a selection taken again), so another follows
    /// it; one that waits for a person or for GitHub changes nothing here.
    ///
    /// shortcut: reads every PR's record twice a pass, as
    /// [`super::owe_replies`] does once; index the open ones with it.
    pub(crate) fn roots_made(&self) -> Result<Vec<(String, Vec<u8>)>, StoreError> {
        let mut made = Vec::new();
        for prefix in [ROOT_PRS, ROOT_LOCKS, ROOT_DRIFT] {
            for key in self.store.list(prefix)? {
                if let Some(record) = self.store.get(&key)? {
                    made.push((key, record.value));
                }
            }
        }
        Ok(made)
    }
}
