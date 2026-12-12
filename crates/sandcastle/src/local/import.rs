//! `import` on the local adapter.
//!
//! When `needs_attention` reports a container outside the staging's
//! state, the operator supplies its resource address and runs the given
//! command on the instance's host after the execution ends.
//!
//! It stands alone, as on `gcp` ([`crate::gcp::import`]): it reads the
//! staging's recorded bundle from the Store and works in a directory of
//! `<dir>` made new for it, `<dir>/import` (else `import-<n>`): it pulls
//! each asset bundle by its digest from the local registry into its
//! `assets/<svc>`, materialises the bundle under its `stack`, takes exactly the bundle's
//! binary, reads each secret of its `env_secrets` again from the
//! instance's env file, then runs `init` and `import` on the staging's own
//! state file with the bundle's inputs and environment. A secret's value
//! goes to the `IaC` process's environment alone; one that cannot be read
//! stops the import, naming it, before any binary runs. So does a state of
//! its `read_state`, each judged again and read, outputs only, into its
//! `read_state`. Nothing under `<dir>` that exists is removed or written
//! over, so a listed state there, or behind a link there, stays as it is.

use std::{path::Path, sync::Arc};

use anyhow::Context;
use sandcastle_core::{
    assets::pull_into,
    binaries::Binaries,
    bundles,
    providers::{
        ApplyRequest, Builder, Registry, Secrets, SharedStates, fresh_dir, read_env_secrets,
        write_outputs,
    },
    staging::{Journal, journal_key},
    store::Store,
};
use sandcastle_iac::Tofu;

/// What an import reads and runs with.
pub struct Import {
    pub store: Arc<dyn Store>,
    pub secrets: Arc<dyn Secrets>,
    /// The instance's shared states, judged again at each read.
    pub states: Arc<dyn SharedStates>,
    pub registry: Arc<dyn Registry>,
    pub builder: Arc<dyn Builder>,
    pub binaries: Binaries,
    /// The runner of the instance's state files.
    pub tofu: Tofu,
}

impl Import {
    /// The container `id` imported at `address` into the state of the
    /// staging `name` from its bundle `digest`, working in `dir`: the
    /// output of `init` and `import`.
    ///
    /// # Errors
    ///
    /// When the staging or its bundle is not in the Store, an asset bundle
    /// cannot be pulled or unpacked, the bundle's binary cannot be verified,
    /// a secret cannot be read, the tree cannot be written, or `init` or
    /// `import` fails.
    pub async fn run(
        &self,
        name: &str,
        digest: &str,
        address: &str,
        id: &str,
        dir: &Path,
    ) -> anyhow::Result<String> {
        let record = self.store.get(&journal_key(name))?;
        let record = record.with_context(|| format!("no staging {name} in the Store"))?;
        let journal: Journal = serde_json::from_slice(&record.value)
            .with_context(|| format!("the journal of {name}"))?;
        let inc = journal.incarnation();
        let bundle = bundles::read(&*self.store, &inc, digest)?;
        // a new workspace: what an earlier import (or anything else) left
        // under `dir` is never cleared, a listed state there included
        let dir = &fresh_dir(dir, "import")?;
        // each judged and read again now, before any binary runs: one that
        // cannot be read, or is refused, stops the import, naming it
        let read = write_outputs(&*self.states, &bundle.read_state, dir).await?;
        let mut inputs = bundle.inputs.clone();
        for (svc, asset) in &mut inputs.assets {
            let dest = dir.join("assets").join(svc.as_str());
            std::fs::create_dir_all(&dest)?;
            pull_into(&*self.registry, &inc, asset, &dest)
                .await
                .with_context(|| format!("pulling the asset bundle of {svc}"))?;
            *asset = dest.display().to_string();
        }
        // as the apply got them: by reference
        for image in inputs.images.values_mut() {
            *image = self.builder.reference(image);
        }
        let resolved = self.binaries.exact(digest, &bundle.iac).await?;
        // read again now: a value changed since the apply is the one
        // imported with
        let secrets = read_env_secrets(&*self.secrets, &bundle.env_secrets).await?;
        let request = ApplyRequest {
            stop_at: None,
            binary: resolved.path.display().to_string(),
            iac: bundle.iac.binary.clone(),
            work: dir.clone(),
            dir: bundle
                .materialise(&dir.join("stack"))
                .with_context(|| format!("writing the bundle into {}", dir.display()))?,
            inputs,
            env: bundle.env.clone(),
            secrets,
            read_state: read,
            bundle: digest.into(),
        };
        self.tofu.import(&request, address, id).await
    }
}
