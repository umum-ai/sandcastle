//! The outputs of the drift plans ([`super::drift_plan`]), each under
//! `drift-plans/<run>/<root>`: written by the run, read by the link the
//! drift issue shows, kept while something links it and [`KEPT`] more.

use std::{collections::BTreeSet, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    ops::{OpError, Ops},
    store::{Store, StoreError},
};

use super::{
    apply::refused,
    drift::{DriftState, ROOT_DRIFT, drift_read, update},
    drift_plan::{DriftRepo, DriftRun, drift_run_read},
};

/// The outputs of the drift plans, `<run>/<root>`.
pub const DRIFT_PLANS: &str = "drift-plans/";

/// How long an output outlives its last link in the drift issue: whoever
/// read that link has the time to follow it.
pub const KEPT: Duration = Duration::from_hours(7 * 24);

/// One root's plan of a drift run, as its link reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftOutput {
    pub run: String,
    pub root: String,
    pub repo: String,
    pub commit: String,
    pub at: String,
    /// `clear`, `drifted` or `failed`.
    pub state: DriftState,
    pub output: String,
}

/// The key of a root's output in a drift run.
pub(super) fn output_key(run: &str, root: &str) -> String {
    format!("{DRIFT_PLANS}{run}/{root}")
}

fn output_read(
    store: &dyn Store,
    run: &str,
    root: &str,
) -> Result<Option<DriftOutput>, StoreError> {
    let key = output_key(run, root);
    let Some(record) = store.get(&key)? else {
        return Ok(None);
    };
    let output =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{key}: {e}")))?;
    Ok(Some(output))
}

pub(super) fn output_put(store: &dyn Store, output: &DriftOutput) -> Result<(), StoreError> {
    let value = serde_json::to_vec(output).expect("a record serializes");
    super::plan::keep(store, &output_key(&output.run, &output.root), &value)
}

/// The keys of the outputs `body`, a drift issue's, links.
pub(super) fn links(body: &str) -> Vec<String> {
    // as a body holds them: `(<the instance's URL>/v1/<key>)`
    (body.split("/v1/").skip(1))
        .filter(|rest| rest.starts_with(DRIFT_PLANS))
        .filter_map(|rest| rest.split_once(')'))
        .map(|(key, _)| key.to_owned())
        .collect()
}

impl Ops {
    /// The output of the root `root` in the drift run `run`.
    ///
    /// # Errors
    ///
    /// `not_found` when there is none (any more), or the Store's failure.
    pub fn drift_output(&self, run: &str, root: &str) -> Result<DriftOutput, OpError> {
        output_read(&*self.store, run, root)?.ok_or_else(|| {
            refused(
                "not_found",
                format!("no output of `{root}` in the drift plan {run}"),
            )
        })
    }

    /// The outcome of `root` in `run`, ended: its output as the execution
    /// wrote it, else a failure written now, so that its link reads why.
    pub(super) fn outcome(
        &self,
        run: &DriftRun,
        repo: &DriftRepo,
        root: &str,
    ) -> Result<DriftOutput, OpError> {
        if let Some(output) = output_read(&*self.store, &run.id, root)? {
            return Ok(output);
        }
        let output = DriftOutput {
            run: run.id.clone(),
            root: root.into(),
            repo: repo.repo.clone(),
            commit: repo
                .commit
                .clone()
                .unwrap_or_else(|_| "no commit read".into()),
            at: run.at.clone(),
            state: DriftState::Failed,
            output: repo
                .commit
                .clone()
                .err()
                .unwrap_or_else(|| "the drift run ended before it planned this root\n".into()),
        };
        output_put(&*self.store, &output)?;
        Ok(output)
    }

    /// Removes the outputs nothing links any more, the last run's aside:
    /// neither a repository's drift nor a body its issue may show links
    /// one, and [`KEPT`] has passed since GitHub answered the edit that
    /// removed its last link (an output the issue never linked waits for
    /// nothing). While a body is being written, which may link any of them,
    /// none goes: a later pass removes them.
    pub(super) async fn prune_outputs(&self) -> Result<(), StoreError> {
        // listed first: what a run started since writes is not among them
        let outputs = self.store.list(DRIFT_PLANS)?;
        let (_, Some(last)) = drift_run_read(&*self.store)? else {
            return Ok(());
        };
        let now = self.clock.now();
        let mut linked = BTreeSet::new();
        for key in self.store.list(ROOT_DRIFT)? {
            let repo = key[ROOT_DRIFT.len()..].replacen('.', "/", 1);
            let (_, drift) = drift_read(&*self.store, &repo)?;
            if self.publishing(&drift).await {
                return Ok(());
            }
            let kept = |at: &Duration| now < *at + KEPT;
            if !drift.unlinked.values().all(kept) {
                update(&*self.store, &repo, |d| d.unlinked.retain(|_, at| kept(at)))?;
            }
            linked.extend(drift.plans.iter().map(|(root, f)| output_key(&f.run, root)));
            linked.extend(drift.bodies.iter().flat_map(|body| links(body)));
            let unlinked = drift.unlinked.into_iter().filter(|(_, at)| kept(at));
            linked.extend(unlinked.map(|(key, _)| key));
        }
        for key in outputs {
            if linked.contains(&key) || key.starts_with(&output_key(&last.id, "")) {
                continue;
            }
            if let Some(record) = self.store.get(&key)? {
                match self.store.delete(&key, record.generation) {
                    Ok(()) | Err(StoreError::Conflict(_)) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}
