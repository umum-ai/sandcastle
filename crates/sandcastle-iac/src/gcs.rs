//! The `IacRunner` on `OpenTofu`'s `gcs` backend.
//!
//! Each staging's state is the object `<name>/default.tfstate` of the state
//! bucket (prefix `<name>`, workspace `default`), never a file of the
//! execution, which Cloud Run loses with it.
//!
//! Native locking is off: every command that could lock runs with
//! `-lock=false`. The one lock an operation honours is Sandcastle's record,
//! which the `StateBackend` on the state bucket writes at
//! `<name>/sandcastle.lock`, beside `<name>/default.tflock`, where the
//! backend writes its own: the backend still takes that one, `-lock` or
//! not, to create a missing state object. This runner never touches either.
//!
//! The exact shape of what it writes and runs (`<dir>` is the request's
//! root module, `<binary>` the request's executable, `<vars>` the four
//! `-var name=…`, `-var images=…`, `-var assets=…`, `-var refs=…` pairs):
//!
//! - the backend, written before `init` as
//!   `<dir>/sandcastle_backend_override.tf.json`, one line:
//!   `{"terraform":{"backend":{"gcs":{"bucket":"<bucket>","prefix":"<name>"}}}}`.
//!   An override file's backend replaces the stack's, or stands where it has
//!   none;
//! - `apply`: `<binary> -chdir=<dir> init -input=false -no-color -lock=false`,
//!   `<binary> -chdir=<dir> apply -auto-approve -input=false -no-color -lock=false <vars>`,
//!   `<binary> -chdir=<dir> output -json -no-color`;
//! - `destroy`: the same `init`, then `destroy` in place of `apply`, no
//!   `output`;
//! - `import` ([`GcsTofu::import`], what `sandcastle import` runs): the same
//!   backend and `init`, then
//!   `<binary> -chdir=<dir> import -input=false -no-color -lock=false <vars> <address> <id>`;
//! - `state`: only when the state object exists, in `<scratch>/<name>` with
//!   the same backend as `backend.tf.json`:
//!   `<binary> -chdir=<scratch>/<name> init -input=false -no-color -lock=false`,
//!   `<binary> -chdir=<scratch>/<name> state list -no-color`;
//! - `outside` and `remove_state` run nothing: they read and delete the
//!   state object through the Store of the state bucket. A labelled
//!   service or job is the staging's own when the state holds its `uid` (a
//!   `google_cloud_run_v2_service` or `google_cloud_run_v2_job`). Each one
//!   outside the state gets two commands, standing alone (no execution's
//!   directory): its `import`,
//!   `sandcastle import --settings <settings> --name <name> --bundle <digest> '<address>' <full name>`,
//!   and its `delete`,
//!   `gcloud run services delete <id> --region <region> --project <project>`
//!   for a service, `gcloud run jobs delete …` for a job;
//! - `version`: `<binary> version -json`.
//!
//! No command has `-state=`: the backend holds the state. Each has
//! `TF_IN_AUTOMATION=1` and the plugin cache of [`Tofu::cmd`] (the shared
//! one in the scratch directory for `tofu`, none for `terraform`, whose
//! cache is not safe to share).

use std::{collections::BTreeSet, path::Path, path::PathBuf, sync::Arc};

use anyhow::Context;
use async_trait::async_trait;
use sandcastle_core::{
    process::{Cmd, ToolFailed},
    providers::{ApplyRequest, IacRunner, Labelled, Logged, StackOutput},
    staging::{ADDRESS, Outside},
    store::Store,
};

use crate::{Tofu, held as held_of, line, parse_output, vars};

/// The backend file written into the request's root module.
pub const BACKEND_FILE: &str = "sandcastle_backend_override.tf.json";

/// The resource types whose `uid` a state holds for each labelled service
/// and job.
const KINDS: [&str; 2] = ["google_cloud_run_v2_service", "google_cloud_run_v2_job"];

pub struct GcsTofu {
    /// The launcher and the plugin cache; its `state_dir` is unused.
    pub tofu: Tofu,
    /// The state bucket's name, as the backend names it.
    pub bucket: String,
    /// The state bucket: its reads and the state's removal.
    pub objects: Arc<dyn Store>,
    /// `<work>/state`: a directory per staging whose state is listed.
    pub scratch: PathBuf,
    /// The instance settings' path, as the import commands name it.
    pub settings: String,
}

/// The state object of the staging `name`.
#[must_use]
pub fn state_key(name: &str) -> String {
    format!("{name}/default.tfstate")
}

impl GcsTofu {
    /// Writes the backend of the staging `name` as `dir/file`.
    fn backend(&self, dir: &Path, file: &str, name: &str) -> anyhow::Result<()> {
        let backend = serde_json::json!({"terraform": {"backend": {"gcs": {
            "bucket": self.bucket, "prefix": name,
        }}}});
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        let path = dir.join(file);
        std::fs::write(&path, backend.to_string())
            .with_context(|| format!("writing {}", path.display()))
    }

    /// The state object's text, if there is one.
    fn state_text(&self, name: &str) -> anyhow::Result<Option<String>> {
        let key = state_key(name);
        let found = self
            .objects
            .get(&key)
            .with_context(|| format!("reading {key}"))?;
        found
            .map(|v| String::from_utf8(v.value).with_context(|| format!("{key} is no text")))
            .transpose()
    }

    /// The backend, `init`, then `args` (`apply`, `destroy` or `import` and
    /// its flags) with the inputs, then `tail`; returns the output of both.
    async fn run(
        &self,
        request: &ApplyRequest,
        args: &[&str],
        tail: &[&str],
    ) -> anyhow::Result<String> {
        let (iac, inputs) = (&request.iac, &request.inputs);
        self.backend(&request.dir, BACKEND_FILE, &inputs.name)?;
        std::fs::create_dir_all(self.tofu.cache(request))?;
        let init = self.tofu.cmd(
            request,
            &["init", "-input=false", "-no-color", "-lock=false"],
        );
        let init = self.tofu.launcher.run(&init).await?;
        let init = init.check(&format!("{iac} init"))?.combined();
        let run = (self.tofu.cmd(request, args))
            .args(vars(inputs))
            .args(tail.iter().copied());
        let ran = self.tofu.launcher.run(&run).await?;
        let output = format!("{init}{}", ran.combined());
        if !ran.success() {
            return Err(ToolFailed {
                message: format!("{iac} {} failed", args[0]),
                output,
            }
            .into());
        }
        Ok(output)
    }

    /// Imports the service `id` (its full resource name) at `address` into
    /// the staging's state, as the apply of `request` would see it: its
    /// backend, `init`, then `import` with its inputs and environment,
    /// without the lock, Sandcastle's record being the only one; returns the
    /// output of both.
    ///
    /// # Errors
    ///
    /// When the backend cannot be written or a command fails or cannot run.
    pub async fn import(
        &self,
        request: &ApplyRequest,
        address: &str,
        id: &str,
    ) -> anyhow::Result<String> {
        let args = ["import", "-input=false", "-no-color", "-lock=false"];
        self.run(request, &args, &[address, id]).await
    }

    /// The command that imports the service `name` at `<address>` from the
    /// bundle `request` runs, standing alone: `sandcastle import`, which
    /// reads that bundle from the Store.
    fn import_command(&self, request: &ApplyRequest, name: &str) -> String {
        let import = Cmd::new("sandcastle").args([
            "import",
            "--settings",
            &self.settings,
            "--name",
            &request.inputs.name,
            "--bundle",
            &request.bundle,
            ADDRESS,
            name,
        ]);
        line(&import)
    }
}

/// The command that deletes the service or job `name`
/// (`projects/<project>/locations/<region>/{services,jobs}/<id>`), when it
/// has that shape.
fn delete_command(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split('/').collect();
    let [
        "projects",
        project,
        "locations",
        region,
        kind @ ("services" | "jobs"),
        id,
    ] = parts[..]
    else {
        return None;
    };
    let delete = Cmd::new("gcloud").args(["run", kind, "delete", id]);
    Some(line(&delete.args([
        "--region",
        region,
        "--project",
        project,
    ])))
}

/// `apply` or `destroy` and their flags.
const fn changing(verb: &str) -> [&str; 5] {
    [
        verb,
        "-auto-approve",
        "-input=false",
        "-no-color",
        "-lock=false",
    ]
}

#[async_trait]
impl IacRunner for GcsTofu {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        let output = self.run(request, &changing("apply"), &[]).await?;
        // `output -json` prints sensitive values: read here, never kept.
        let read = self.tofu.cmd(request, &["output", "-json", "-no-color"]);
        let read = self.tofu.launcher.run(&read).await.and_then(|o| {
            anyhow::ensure!(o.success(), "{} output -json failed", request.iac);
            parse_output(&o.stdout)
        });
        match read {
            Ok(value) => Ok(Logged { value, output }),
            Err(e) => Err(ToolFailed {
                message: format!("{e:#}"),
                output,
            }
            .into()),
        }
    }

    async fn destroy(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        self.run(request, &changing("destroy"), &[]).await
    }

    /// Reads the state object (none: nothing is held), running nothing and
    /// taking no lock: a labelled service whose `uid` it does not hold is
    /// outside, with its standalone import and delete commands.
    async fn outside(
        &self,
        request: &ApplyRequest,
        labelled: &[Labelled],
    ) -> anyhow::Result<Vec<Outside>> {
        let name = &request.inputs.name;
        let mut held = BTreeSet::new();
        if let Some(text) = self.state_text(name)? {
            for kind in KINDS {
                let uids = held_of(&text, kind, "uid");
                held.extend(uids.with_context(|| format!("reading {}", state_key(name)))?);
            }
        }
        let outside: Vec<_> = labelled
            .iter()
            .filter(|s| !held.contains(&s.id))
            .map(|s| Outside {
                name: s.name.clone(),
                id: s.id.clone(),
                import: self.import_command(request, &s.name),
                delete: delete_command(&s.name),
            })
            .collect();
        Ok(outside)
    }

    /// `state list` reads the state through the backend: a scratch root
    /// module holding only the backend, initialised. No state object: no
    /// command.
    async fn state(&self, name: &str, binary: &str, iac: &str) -> anyhow::Result<Vec<String>> {
        if self.objects.get(&state_key(name))?.is_none() {
            return Ok(Vec::new());
        }
        let dir = self.scratch.join(name);
        self.backend(&dir, "backend.tf.json", name)?;
        let cmd = |args: &[&str]| {
            let mut cmd = Cmd::new(binary)
                .args([format!("-chdir={}", dir.display())])
                .args(args.iter().copied());
            cmd.env.insert("TF_IN_AUTOMATION".into(), "1".into());
            if iac != "terraform" {
                let cache = self.tofu.plugin_cache.display().to_string();
                cmd.env.insert("TF_PLUGIN_CACHE_DIR".into(), cache);
            }
            cmd
        };
        if iac != "terraform" {
            std::fs::create_dir_all(&self.tofu.plugin_cache)?;
        }
        let init = cmd(&["init", "-input=false", "-no-color", "-lock=false"]);
        self.tofu
            .launcher
            .run(&init)
            .await?
            .check(&format!("{iac} init"))?;
        let list = cmd(&["state", "list", "-no-color"]);
        let out = self.tofu.launcher.run(&list).await?;
        let out = out.check(&format!("{iac} state list"))?;
        Ok(out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect())
    }

    async fn version(&self, binary: &str) -> anyhow::Result<String> {
        self.tofu.version(binary).await
    }

    /// Deletes the state object at the generation read. The lock record is
    /// not this runner's: the destroy releases it afterwards.
    async fn remove_state(&self, name: &str) -> anyhow::Result<()> {
        let key = state_key(name);
        let Some(found) = self.objects.get(&key)? else {
            return Ok(());
        };
        self.objects
            .delete(&key, found.generation)
            .with_context(|| format!("removing {key}"))
    }
}

#[cfg(test)]
mod tests;
