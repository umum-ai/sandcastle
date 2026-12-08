//! `import` on the `gcp` adapter: the command a seq `needs_attention` for a
//! Cloud Run service outside the staging's state names (PRD §10), run by a
//! human once the execution has ended, from a directory of their own.
//!
//! It stands alone: it reads the staging's recorded bundle from the Store
//! (the stack and its modules as applied, the inputs, the `IaC`
//! environment, the binary), pulls each recorded asset bundle by its digest
//! from Artifact Registry with the caller's own Google credential into a
//! fresh `<dir>/assets/<svc>` (before any binary runs: one that cannot be
//! unpacked stops the import there), materialises it under `<dir>/stack`, takes the
//! bundle's binary at its version for this host (the `tofu` on `PATH` when it
//! reports that version, else one kept or downloaded under `<dir>/iac`: the
//! bundle's checksum is of the converge job's platform), writes the `gcs` backend (the state
//! bucket, prefix the staging's name) into the root module and runs `init`,
//! then `import` of the service at the address the human gave, with the
//! bundle's inputs (its images by reference, its assets as those
//! directories) and environment, each secret of its `env_secrets` read
//! again from Secret Manager with the caller's own credential (it needs
//! `secretAccessor` on them). No execution's directory is read.

use std::{collections::BTreeMap, path::Path};

use anyhow::Context;
use sandcastle_core::{
    assets::pull_into,
    bundles,
    config::{Iac, Settings},
    providers::{ApplyRequest, Builder, EnvSecret, Secrets},
    staging::{Journal, journal_key},
};

use super::{
    World,
    converge::{binaries, runner},
};

/// The service `id` (its full resource name) imported at `address` into the
/// state of the staging `name` from its bundle `digest`, working in `dir`:
/// the output of `init` and `import`.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, the staging or its bundle is not
/// in the Store, an asset bundle cannot be pulled or unpacked, the bundle's
/// binary cannot be verified, the tree cannot be written, or `init` or
/// `import` fails.
pub async fn import(
    settings: Settings,
    world: &World,
    name: &str,
    digest: &str,
    address: &str,
    id: &str,
    dir: &Path,
) -> anyhow::Result<String> {
    let gcp = settings.gcp()?.clone();
    let store = world.bucket(&gcp.store_bucket);
    let record = store.get(&journal_key(name))?;
    let record = record.with_context(|| format!("no staging {name} in the Store"))?;
    let journal: Journal =
        serde_json::from_slice(&record.value).with_context(|| format!("the journal of {name}"))?;
    let inc = journal.incarnation();
    let bundle = bundles::read(&*store, &inc, digest)?;
    let mut inputs = bundle.inputs.clone();
    // pulled before any binary runs: an asset that cannot be unpacked stops
    // the import before anything is launched
    let registry = world.assets(&gcp);
    for (svc, asset) in &mut inputs.assets {
        let dest = dir.join("assets").join(svc.as_str());
        if dest.exists() {
            std::fs::remove_dir_all(&dest)?;
        }
        std::fs::create_dir_all(&dest)?;
        pull_into(&registry, &inc, asset, &dest)
            .await
            .with_context(|| format!("pulling the asset bundle of {svc}"))?;
        *asset = dest.display().to_string();
    }
    // the bundle's binary at its version, built for this host: the bundle's
    // checksum is of the converge job's platform (amd64), which a host of
    // another (an aarch64 workstation) cannot run
    let iac = Iac {
        binary: bundle.iac.binary.clone(),
        version: bundle.iac.version.clone(),
    };
    let runner = runner(world, &gcp, dir);
    let resolved = binaries(world, &settings, dir)
        .configured(Some(&iac), &runner)
        .await?;
    let builder = world.builder(&gcp);
    // as the apply got them: by reference
    for image in inputs.images.values_mut() {
        *image = builder.reference(image);
    }
    // each read again now, with the caller's own credential: a value
    // changed since the apply is the one imported with
    let secrets = world.secrets(&gcp);
    let mut env_secrets = BTreeMap::new();
    for (var, secret) in &bundle.env_secrets {
        let value = (secrets.read(secret).await)
            .with_context(|| format!("the env secret {secret} of {var} cannot be read"))?;
        let secret = secret.clone();
        let read = EnvSecret {
            secret,
            value,
            shell: None,
        };
        env_secrets.insert(var.clone(), read);
    }
    let request = ApplyRequest {
        binary: resolved.path.display().to_string(),
        iac: bundle.iac.binary.clone(),
        work: dir.to_path_buf(),
        dir: bundle
            .materialise(&dir.join("stack"))
            .with_context(|| format!("writing the bundle into {}", dir.display()))?,
        inputs,
        env: bundle.env.clone(),
        secrets: env_secrets,
        bundle: digest.into(),
    };
    runner.import(&request, address, id).await
}
