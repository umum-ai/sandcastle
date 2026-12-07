//! What `serve` and `reconcile` start from on the `gcp` adapter.
//!
//! The instance settings' `cloud.gcp`, the Store on Cloud Storage, and GitHub as
//! the App, its secrets read from the files Cloud Run mounts
//! (`cloud.gcp.secrets`, the layout of `sandcastle-local`'s secret area).
//! The providers not built yet refuse by name ([`Missing`]).

use std::{path::Path, sync::Arc};

use anyhow::Context;
use sandcastle_core::{
    clock::{Clock, SystemClock},
    config::Settings,
    ops::{Ops, Providers},
};
use sandcastle_gcp::{
    credentials::Credentials,
    missing::Missing,
    storage::{GcsStore, STORAGE},
};
use sandcastle_local::process::identity;

use crate::{local::app_github, serve::Started};

/// The settings of `path` on the `gcp` adapter, with Cloud Storage's API
/// and the credentials of the environment (`GOOGLE_OAUTH_ACCESS_TOKEN`, else
/// the metadata server).
///
/// # Errors
///
/// When the settings cannot be read or have no `cloud.gcp`, or GitHub as the
/// App cannot be made (as [`start`]).
pub fn load(path: &Path) -> anyhow::Result<Started> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let named = || format!("the instance settings {}", path.display());
    let settings = Settings::from_yaml(&text).with_context(named)?;
    let credentials = Arc::new(Credentials::from_env(Arc::new(SystemClock)));
    start(settings, STORAGE, credentials, Arc::new(SystemClock)).with_context(named)
}

/// `settings` on the `gcp` adapter, its Store in `cloud.gcp.store_bucket` of
/// the Cloud Storage API at `storage`, called with `credentials`, its Ops on
/// `clock`.
///
/// # Errors
///
/// When the settings have no `cloud.gcp`, or its secrets lack the App's id
/// or key (the error names which).
pub fn start(
    settings: Settings,
    storage: &str,
    credentials: Arc<Credentials>,
    clock: Arc<dyn Clock>,
) -> anyhow::Result<Started> {
    let gcp = settings.gcp()?;
    let secrets = Path::new(&gcp.secrets).to_path_buf();
    let store = Arc::new(GcsStore::new(storage, &gcp.store_bucket, credentials));
    let http = Arc::new(app_github(&settings, &secrets)?);
    let settings = Arc::new(settings);
    let missing = Arc::new(Missing);
    let ops = Ops::new(
        Providers {
            settings: settings.clone(),
            store,
            github: http.clone(),
            executor: missing.clone(),
            images: missing.clone(),
            builder: missing.clone(),
            registry: missing.clone(),
            state: missing,
            clock,
        },
        identity(std::process::id())?,
    );
    Ok(Started {
        ops: ops.with_hooks(http.clone()),
        settings,
        http,
        secrets,
    })
}
