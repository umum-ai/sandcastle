//! The destroy of a staging by a run.

use crate::{bundles, events::What, faults::during, process::ToolFailed, store::faulted};

use super::{
    converge::{Kept, Stop, within},
    journal::update,
    run::Run,
};

impl Run<'_> {
    /// The destroy of a `down`, holding the state's record.
    pub(super) async fn down(&self) -> Result<(), Stop> {
        let lock = self.hold("destroy").await?;
        let destroyed = self.step("destroy", None, self.destroy()).await;
        let released = self.unhold(&lock).await;
        destroyed?;
        released
    }

    /// Destroys what the staging was applied from, from its bundles in the
    /// Store (the newest first, an older one while the state still holds
    /// resources), each with its own files, inputs, `IaC` environment and
    /// executable, and nothing from GitHub; then verifies that its state
    /// holds no resource and that no container labelled for it remains. Only
    /// then it removes its working directories and state, and the journal
    /// references no bundle. The run history (events and full outputs) and
    /// the bundles stay.
    async fn destroy(&self) -> anyhow::Result<()> {
        let journal = &self.journal;
        let (store, name, iac) = (&*self.c.store, self.name(), &self.c.iac);
        // The IaC destroy runs only for what its state manages: an apply that
        // failed before writing state (at init, say) left nothing to destroy,
        // and a destroy would fail the same way.
        // The executable of the last bundle visited: what its destroy left is
        // read with it, so an older bundle's executable is needed only while
        // the state still holds resources. A staging with no bundle never
        // ran an apply (each is referenced before it runs), so it has no
        // state: nothing is resolved or run for it.
        // (the executable, which binary it is)
        let mut binary: Option<(String, String)> = None;
        let (mut output, mut attempt, mut kept) = (None, None, None);
        for digest in journal.bundles.iter().rev() {
            if let Some((b, which)) = &binary
                && iac.state(name, b, which).await?.is_empty()
            {
                break;
            }
            // Do not replace an interrupted attempt's output with a refusal
            // to start the next bundle. Still check state and inventory below.
            if binary.is_some() && self.stop_at.is_some_and(|at| self.c.clock.now() >= at) {
                break;
            }
            let bundle = bundles::read(store, &self.inc(), digest)?;
            // A failure to recover the binary is the step `iac`'s.
            let resolved = self.step("iac", None, self.exact(digest, &bundle));
            let resolved = resolved.await.map_err(within)?;
            let b = resolved.path.display().to_string();
            let which = bundle.iac.binary.clone();
            let empty = binary.is_none() && iac.state(name, &b, &which).await?.is_empty();
            binary = Some((b, which));
            if empty {
                break;
            }
            // Its shared states read again, within today's reach: one that
            // cannot be read fails a step `iac` of its own, naming it. A
            // bundle that lists none runs no such step.
            let read = if bundle.read_state.is_empty() {
                Vec::new()
            } else {
                let read = self.step("iac", None, self.read_shared(&bundle.read_state));
                read.await.map_err(within)?
            };
            let assets = self.pull_assets(&bundle.inputs.assets).await?;
            let request = self
                .request(&bundle, &resolved.path, &assets, &read)
                .await?;
            self.event(What::DestroyBundle {
                bundle: digest.clone(),
            })?;
            let run = during!(self.c.faults, "mid-destroy", iac.destroy(&request));
            // A failed attempt is reported with what remains after it.
            (output, attempt) = match run.await {
                Ok(o) => (Some(o), None),
                // its state or lock is the Store's: no failure of the tool
                Err(e) if faulted(&e).is_some() => return Err(e),
                Err(e) => (
                    e.downcast_ref::<ToolFailed>().map(|t| t.output.clone()),
                    Some(format!("{e:#}")),
                ),
            };
            // Kept before the checks: a check that errors must not lose the
            // destroy's output, and a failure links the last such record.
            kept = match &attempt {
                Some(e) => self.keep_failed("destroy", output.as_ref().unwrap_or(e)),
                None => output.as_deref().map(|o| self.keep(o)).transpose()?,
            };
        }
        let mut remains = Vec::new();
        let state = match &binary {
            Some((binary, which)) => iac.state(name, binary, which).await?,
            None => Vec::new(),
        };
        if !state.is_empty() {
            remains.push(format!("in the IaC state: {}", state.join(", ")));
        }
        let containers = self.c.remnants.containers(name).await?;
        if !containers.is_empty() {
            remains.push(format!(
                "containers labelled sandcastle={name}: {}",
                containers
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        // Both checks decide: an attempt that failed yet left nothing
        // behind still destroyed the staging.
        if !remains.is_empty() {
            let failed =
                attempt.map_or(String::new(), |e| format!("; the IaC destroy failed: {e}"));
            let message = format!(
                "{name} is not destroyed; remaining {}{failed}",
                remains.join("; ")
            );
            return Err(match output {
                Some(output) => Kept {
                    message,
                    output,
                    link: kept,
                }
                .into(),
                None => anyhow::anyhow!(message),
            });
        }
        iac.remove_state(name).await?;
        update(store, name, |j| {
            (j.bundles, j.good, j.pending) = (Vec::new(), None, None);
        })?;
        match std::fs::remove_dir_all(self.c.work.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}
