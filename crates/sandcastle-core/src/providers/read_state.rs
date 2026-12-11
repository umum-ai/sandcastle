//! The `SharedStates` of PRD §12: the long-lived states a config's
//! `read_state` lists, which a run reads the outputs of and never writes.
//!
//! The `IaC` process never gets a listed state's address. Before the step
//! `iac` of every run the adapter reads each listed state, and the core
//! writes a state file of its outputs only into the run's own directory
//! ([`write_outputs`]); the stack reads those files with
//! `terraform_remote_state` and backend `local`, their paths given in the
//! variable [`VARIABLE`].

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde_json::{Value, json};

use super::Result;

/// The stack's variable listing the run-local state files of the
/// config's `read_state`, in its order (`list(string)`), given in the
/// environment as `TF_VAR_read_state` only when the list is not empty.
pub const VARIABLE: &str = "read_state";

/// The shared states the instance reaches: on the local adapter the state
/// files `cloud.local.read_state` lists, on `gcp` the objects
/// `cloud.gcp.read_state` lists.
#[async_trait]
pub trait SharedStates: Send + Sync {
    /// The problems of the config's source `source`, each naming it: not
    /// listed by the settings, aliasing the stagings' own state, one a
    /// staging's run could write (an overlap), not existing, or not
    /// judged. Empty: none. It reads no state's content.
    async fn reach(&self, source: &str) -> Vec<String>;

    /// The bytes of the state `source`, read now (the local adapter judges
    /// its alias and overlap again first): an error names it and never a
    /// value of the state.
    async fn read(&self, source: &str) -> Result<Vec<u8>>;
}

/// The shared states of an instance that lists none.
pub struct NoSharedStates;

#[async_trait]
impl SharedStates for NoSharedStates {
    async fn reach(&self, source: &str) -> Vec<String> {
        vec![format!(
            "{source} is not listed: this instance's settings list no read_state"
        )]
    }

    async fn read(&self, source: &str) -> Result<Vec<u8>> {
        anyhow::bail!("{source} cannot be read: this instance's settings list no read_state")
    }
}

/// The state file of format version 4 holding only the outputs of the
/// state `bytes`, each as the source has it (`value`, `type`,
/// `sensitive`), and no resource.
///
/// # Errors
///
/// When `bytes` is no state of format version 4; the error holds nothing
/// of `bytes`.
pub fn outputs_only(bytes: &[u8]) -> Result<Vec<u8>> {
    let state: Value =
        serde_json::from_slice(bytes).map_err(|_| anyhow::anyhow!("it holds no JSON state"))?;
    anyhow::ensure!(
        state["version"] == 4,
        "it is not a state of format version 4"
    );
    let outputs = match &state["outputs"] {
        Value::Null => json!({}),
        Value::Object(o) => Value::Object(o.clone()),
        _ => anyhow::bail!("its outputs are not an object"),
    };
    let file = json!({
        "version": 4,
        "terraform_version": state["terraform_version"].as_str().unwrap_or("1.0.0"),
        "serial": 1,
        "lineage": state["lineage"].as_str().unwrap_or("sandcastle-read-state"),
        "outputs": outputs,
        "resources": [],
        "check_results": null,
    });
    Ok(serde_json::to_vec_pretty(&file)?)
}

/// Each source of `sources` read now from `states` and written, outputs
/// only, as `<i>.tfstate` into a directory of `parent` made new for them
/// (`read_state`, else `read_state-<n>`): the paths, in `sources`' order.
///
/// Every source is read (and, on the local adapter, judged) before
/// anything is written, and nothing that exists is removed or written
/// over: a listed state under `parent` stays as it is. A source that
/// cannot be read fails, naming it.
///
/// # Errors
///
/// When a source cannot be read or holds no state of format version 4, or
/// `parent` cannot be written.
pub async fn write_outputs(
    states: &dyn SharedStates,
    sources: &[String],
    parent: &Path,
) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for source in sources {
        let failed =
            |e: anyhow::Error| anyhow::anyhow!("the listed state {source} cannot be read: {e:#}");
        let bytes = states.read(source).await.map_err(failed)?;
        files.push(outputs_only(&bytes).map_err(failed)?);
    }
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let dir = fresh_dir(parent, "read_state")?;
    let mut paths = Vec::new();
    for (i, file) in files.into_iter().enumerate() {
        let path = dir.join(format!("{i}.tfstate"));
        std::io::Write::write_all(&mut std::fs::File::create_new(&path)?, &file)?;
        paths.push(path);
    }
    Ok(paths)
}

/// A directory of `parent` (made if missing) that did not exist, made
/// now: `<name>`, else `<name>-<n>`. Nothing that exists is reused.
///
/// # Errors
///
/// When `parent` cannot be written.
pub fn fresh_dir(parent: &Path, name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(parent)?;
    for n in 0.. {
        let name = if n == 0 {
            name.to_owned()
        } else {
            format!("{name}-{n}")
        };
        let dir = parent.join(name);
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    unreachable!("a directory is made before the names run out")
}
