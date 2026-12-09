//! The config's `read_state` on the local adapter (PRD §12): shared state
//! files the settings list (`cloud.local.read_state`), each judged on every
//! pass and at approval, read before the step `iac` of every run into a
//! run-local file of its outputs only, and never written.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

use crate::common::{CONFIG, Harness};
use serde_json::{Value, json};

mod bundles;
mod outputs;
mod rejudged;
mod run_failure;
mod untouched;

/// A value of the fixtures that nothing Sandcastle writes may hold.
pub const DISTINCT: &str = "fixture-7f3a9c-never-written";

/// A state of format version 4 with `outputs` (name to value, the first
/// one sensitive when `sensitive`) and a resource whose attribute holds
/// [`DISTINCT`].
pub fn state(outputs: &[(&str, Value)], sensitive: bool) -> Vec<u8> {
    let mut map = serde_json::Map::new();
    for (i, (name, value)) in outputs.iter().enumerate() {
        let typ = if value.is_string() {
            json!("string")
        } else {
            json!("number")
        };
        let output = json!({"value": value, "type": typ, "sensitive": sensitive && i == 0});
        map.insert((*name).into(), output);
    }
    let resource = json!({
        "mode": "managed", "type": "null_resource", "name": "kept",
        "provider": "provider[\"registry.opentofu.org/hashicorp/null\"]",
        "instances": [{"schema_version": 0, "attributes": {"id": DISTINCT}}],
    });
    let state = json!({
        "version": 4, "terraform_version": "1.13.11", "serial": 9, "lineage": "shared-lineage",
        "outputs": map, "resources": [resource], "check_results": null,
    });
    serde_json::to_vec_pretty(&state).unwrap()
}

/// Shared states in a directory of their own, outside the data directory:
/// the directory mode 0555 and each file 0444, as the stand makes them.
pub struct Shared {
    root: tempfile::TempDir,
}

impl Shared {
    pub fn new() -> Self {
        let shared = Self {
            root: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir(shared.dir()).unwrap();
        chmod(&shared.dir(), 0o555);
        shared
    }

    /// The directory of the states.
    pub fn dir(&self) -> PathBuf {
        self.root.path().join("shared")
    }

    /// The path of the state `file`.
    pub fn path(&self, file: &str) -> String {
        self.dir().join(file).display().to_string()
    }

    /// Writes `bytes` as `file` (0444), the directory left 0555.
    pub fn write(&self, file: &str, bytes: &[u8]) {
        let path = self.dir().join(file);
        chmod(&self.dir(), 0o755);
        if path.exists() {
            chmod(&path, 0o644);
        }
        std::fs::write(&path, bytes).unwrap();
        chmod(&path, 0o444);
        chmod(&self.dir(), 0o555);
    }

    /// Runs `change` on the directory made writable for it.
    pub fn changing(&self, change: impl FnOnce(&Path)) {
        chmod(&self.dir(), 0o755);
        change(&self.dir());
        chmod(&self.dir(), 0o555);
    }

    /// Every entry of the directory with its mode and bytes (a link's
    /// target), sorted: what no run may change.
    pub fn snapshot(&self) -> Vec<(String, u32, Vec<u8>)> {
        let mut found: Vec<_> = std::fs::read_dir(self.dir())
            .unwrap()
            .map(|e| {
                let path = e.unwrap().path();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                let bytes = match std::fs::read_link(&path) {
                    Ok(target) => target.display().to_string().into_bytes(),
                    Err(_) => std::fs::read(&path).unwrap(),
                };
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, meta.permissions().mode(), bytes)
            })
            .collect();
        found.sort();
        found
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // writable again, so that the temporary directory is removed
        chmod(&self.dir(), 0o755);
    }
}

pub fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// The test config of instance `test` with `read_state` `sources`.
pub fn reading(sources: &[&str]) -> String {
    let line = "\nrepos: [";
    let list = sources
        .iter()
        .map(|s| format!("{s:?}"))
        .collect::<Vec<_>>()
        .join(", ");
    let config = CONFIG.replace("{instance}", "test");
    config.replacen(line, &format!("\nread_state: [{list}]{line}"), 1)
}

impl Harness {
    /// This instance with `sources` as its settings' `cloud.local.read_state`:
    /// `serve` and every execution started from now on.
    pub fn list_states(&mut self, sources: &[&str]) {
        let mut settings = (*self.settings).clone();
        let local = settings.cloud.local.as_mut().unwrap();
        local.read_state = sources.iter().map(|s| (*s).to_owned()).collect();
        self.settings = Arc::new(settings);
        self.restart();
    }
}

/// The instance `test` listing `sources`, on the config reading `sources`,
/// current as if approved.
pub fn reading_harness(sources: &[&str]) -> Harness {
    let mut h = Harness::new();
    h.list_states(sources);
    h.reconfigure(&reading(sources));
    h
}
