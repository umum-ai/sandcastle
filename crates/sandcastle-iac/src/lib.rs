//! Run the stack with the requested `OpenTofu` or Terraform executable.
//! Apply passes the stack variables and the config's `env` and reads the
//! `sandcastle` output. Destroy uses the same module and inputs.
//! The local backend keeps one state file per staging. We list resources
//! with `state list` and read the file to identify containers outside the
//! state. [`gcs`] runs the same stack on the `gcs` backend.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
pub use sandcastle_core::config::parse_duration;
use sandcastle_core::{
    clock::Clock,
    process::{Cmd, Launcher, Output, StopAt, ToolFailed},
    providers::{
        ApplyRequest, IacRunner, Labelled, LeftLocks, Logged, PlanRequest, Probe, StackOutput,
        StillLeads, read_state,
    },
    staging::{ADDRESS, Outside},
};
use serde_json::Value;

pub mod gcs;
mod plan;

/// How long a probe may take when the stack gives no `timeout`.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Tofu {
    pub clock: Arc<dyn Clock>,
    pub launcher: Arc<dyn Launcher>,
    /// Holds `<name>.tfstate` of each staging.
    pub state_dir: PathBuf,
    /// `OpenTofu`'s providers are downloaded once per instance. Parallel
    /// `OpenTofu` executions share it: `OpenTofu` (1.10 and later; 1.13 is
    /// pinned) locks the plugin cache directory with `flock` around `tofu
    /// init`, which its CLI configuration documents as concurrency safe on a
    /// local filesystem. Terraform documents its cache as not safe for
    /// concurrent use: each Terraform execution has its own ([`Tofu::cache`]).
    /// Everything else a run writes is the staging's own: its state file and
    /// its module directory under `work/<name>/<seq>`.
    pub plugin_cache: PathBuf,
    /// The instance settings' path, as the import commands name it.
    pub settings: String,
    /// Frees a long-lived root's state of a lock a dead start left, before
    /// each use of the root; none where nothing is known of the starts.
    pub left_locks: Option<Arc<dyn LeftLocks>>,
}

impl Tofu {
    /// The plugin cache of the request's runs: the shared one for `tofu`;
    /// for `terraform` the execution's own, `<work>/plugins`.
    #[must_use]
    pub fn cache(&self, request: &ApplyRequest) -> PathBuf {
        self.cache_of(&request.iac, &request.work)
    }

    fn cache_of(&self, iac: &str, work: &Path) -> PathBuf {
        match iac {
            "terraform" => work.join("plugins"),
            _ => self.plugin_cache.clone(),
        }
    }

    /// A command of the request's binary, its env secrets' values and its
    /// run-local shared states (`TF_VAR_read_state`, a JSON list) in its
    /// environment. The cache is set explicitly, over any
    /// `TF_PLUGIN_CACHE_DIR` of the host or of the config's `env`.
    #[must_use]
    pub fn cmd(&self, request: &ApplyRequest, args: &[&str]) -> Cmd {
        let mut cmd = Cmd::new(&request.binary)
            .args([format!("-chdir={}", request.dir.display())])
            .args(args.iter().copied());
        cmd.env = request.env.clone();
        cmd.env.insert("TF_IN_AUTOMATION".into(), "1".into());
        cmd.env.insert(
            "TF_PLUGIN_CACHE_DIR".into(),
            self.cache(request).display().to_string(),
        );
        let secrets = request.secrets.iter();
        cmd.env
            .extend(secrets.map(|(var, s)| (var.clone(), s.value.clone())));
        if !request.read_state.is_empty() {
            // the run-local files only: no listed state's address reaches
            // the run, over any value of the config's `env`
            let paths = request.read_state.iter().map(|p| p.display().to_string());
            let list = serde_json::Value::from(paths.collect::<Vec<_>>()).to_string();
            cmd.env
                .insert(format!("TF_VAR_{}", read_state::VARIABLE), list);
        }
        cmd
    }

    fn state_file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.tfstate"))
    }

    /// Imports the container `id` at `address` into the staging's state, as
    /// the apply of `request` would see it: `init`, then `import` with its
    /// state, inputs and environment; returns the output of both.
    ///
    /// # Errors
    ///
    /// When a command fails or cannot run.
    pub async fn import(
        &self,
        request: &ApplyRequest,
        address: &str,
        id: &str,
    ) -> anyhow::Result<String> {
        let (_, output) = self.run(request, &["import"], &[address, id]).await?;
        Ok(output)
    }

    async fn execute(&self, request: &ApplyRequest, cmd: &Cmd) -> anyhow::Result<Output> {
        if let Some(at) = request.stop_at {
            let stop = StopAt {
                clock: &*self.clock,
                at,
            };
            stop.check()?;
            self.launcher.run_stoppable(cmd, stop).await
        } else {
            self.launcher.run(cmd).await
        }
    }

    /// `init`, then `args` (`apply` or `destroy` and `-auto-approve`, or
    /// `import`) with the state and the inputs, then `tail`; returns the
    /// state argument and the output of both.
    async fn run(
        &self,
        request: &ApplyRequest,
        args: &[&str],
        tail: &[&str],
    ) -> anyhow::Result<(String, String)> {
        std::fs::create_dir_all(&self.state_dir)?;
        std::fs::create_dir_all(self.cache(request))?;
        let (iac, inputs) = (&request.iac, &request.inputs);
        let state = format!("-state={}", self.state_file(&inputs.name).display());
        let init = self.cmd(request, &["init", "-input=false", "-no-color"]);
        let init = self
            .execute(request, &init)
            .await?
            .check(&format!("{iac} init"))?;
        let run = (self.cmd(request, args))
            .args(["-input=false", "-no-color", &state])
            .args(vars(inputs))
            .args(tail.iter().copied());
        let init = init.combined();
        let ran = self.execute(request, &run).await?;
        let output = format!("{init}{}", ran.combined());
        if !ran.success() {
            return Err(ToolFailed {
                message: format!("{iac} {} failed", args[0]),
                output,
            }
            .into());
        }
        Ok((state, output))
    }
}

/// The command that imports the resource `id` at `<address>` from the
/// bundle `request` runs: `sandcastle import` on the instance settings
/// `settings`.
///
/// It stands alone: it reads that bundle from the Store and each secret of
/// its `env_secrets` when it runs, so no value is in it.
#[must_use]
pub fn import_command(settings: &str, request: &ApplyRequest, id: &str) -> String {
    let import = Cmd::new("sandcastle").args([
        "import",
        "--settings",
        settings,
        "--name",
        &request.inputs.name,
        "--bundle",
        &request.bundle,
        ADDRESS,
        id,
    ]);
    line(&import)
}

/// `cmd` as one line of a POSIX shell, run by `env` with its environment
/// (with none, as it is), every word quoted.
#[must_use]
pub fn line(cmd: &Cmd) -> String {
    // Operands of `env`, not shell assignments: a name the process
    // environment takes, such as `TF_VAR_external-port`, is no assignment to
    // a shell.
    let env = cmd.env.iter().map(|(k, v)| quote(&format!("{k}={v}")));
    let program = std::iter::once(cmd.program.display().to_string());
    let rest = program.chain(cmd.args.iter().cloned()).map(|w| quote(&w));
    let prefix = (!cmd.env.is_empty()).then(|| "env".to_owned());
    let words = prefix.into_iter().chain(env);
    words.chain(rest).collect::<Vec<_>>().join(" ")
}

/// Pass the staging name, image digests or references, unpacked asset
/// directories and resolved commit SHAs as the stack's four `-var` arguments.
#[must_use]
pub fn vars(inputs: &sandcastle_core::providers::StackInputs) -> [String; 8] {
    [
        "-var".into(),
        format!("name={}", inputs.name),
        "-var".into(),
        format!("images={}", json(&inputs.images)),
        "-var".into(),
        format!("assets={}", json(&inputs.assets)),
        "-var".into(),
        format!("refs={}", json(&inputs.refs)),
    ]
}

/// `word` as one word of a POSIX shell: as it is when it holds only
/// characters no shell treats specially, else in single quotes.
fn quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./=:,@%+".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.into();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The ids of the managed Docker containers (`docker_container`) a state
/// of format version 4 holds, in any module.
///
/// # Errors
///
/// When the state is no JSON of format version 4.
pub fn held_containers(state: &str) -> anyhow::Result<BTreeSet<String>> {
    held(state, "docker_container", "id")
}

/// The `attribute` of each instance of the managed resources of type `kind`
/// a state of format version 4 holds, in any module.
///
/// Data sources and other resources do not count. Nothing else of the
/// state is kept: it holds sensitive values.
///
/// # Errors
///
/// When the state is no JSON of format version 4.
pub fn held(state: &str, kind: &str, attribute: &str) -> anyhow::Result<BTreeSet<String>> {
    let state: Value =
        serde_json::from_str(state).map_err(|_| anyhow!("the state file holds no JSON"))?;
    anyhow::ensure!(
        state["version"] == 4,
        "the state file is not of format version 4"
    );
    let resources = state["resources"].as_array().into_iter().flatten();
    Ok(resources
        .filter(|r| r["mode"] == "managed" && r["type"] == kind)
        .flat_map(|r| r["instances"].as_array().into_iter().flatten())
        .filter_map(|i| i["attributes"][attribute].as_str().map(str::to_owned))
        .collect())
}

fn json(map: &BTreeMap<String, String>) -> String {
    // A JSON object of strings is also an HCL object, as `-var` reads it.
    serde_json::to_string(map).expect("a map of strings serializes")
}

#[async_trait]
impl IacRunner for Tofu {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        let (state, output) = self.run(request, &["apply", "-auto-approve"], &[]).await?;
        // `output -json` prints sensitive values: its output is read here
        // and never kept, a failure included.
        let read = self.cmd(request, &["output", "-json", "-no-color", &state]);
        let read = self.launcher.run(&read).await.and_then(|o| {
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

    async fn plan(&self, request: &PlanRequest) -> anyhow::Result<Logged<()>> {
        self.plan_root(request).await
    }

    async fn apply_plan(
        &self,
        request: &PlanRequest,
        lease: &dyn StillLeads,
    ) -> anyhow::Result<Option<Logged<()>>> {
        self.apply_root(request, lease).await
    }

    async fn drift(&self, request: &PlanRequest) -> anyhow::Result<Logged<bool>> {
        self.plan_drift(request).await
    }

    async fn destroy(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        self.run(request, &["destroy", "-auto-approve"], &[])
            .await
            .map(|(_, output)| output)
    }

    /// Reads the state file Sandcastle keeps for the staging (none: nothing
    /// is held), never running the binary; the import commands set the
    /// apply's cache, which exists before they run.
    async fn outside(
        &self,
        request: &ApplyRequest,
        labelled: &[Labelled],
    ) -> anyhow::Result<Vec<Outside>> {
        let file = self.state_file(&request.inputs.name);
        let held = match std::fs::read_to_string(&file) {
            Ok(text) => {
                held_containers(&text).with_context(|| format!("reading {}", file.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
        };
        let outside: Vec<_> = labelled
            .iter()
            .filter(|c| !held.contains(&c.id))
            .map(|c| Outside {
                name: c.name.clone(),
                id: c.id.clone(),
                import: import_command(&self.settings, request, &c.id),
                delete: None,
            })
            .collect();
        if !outside.is_empty() {
            std::fs::create_dir_all(self.cache(request))?;
        }
        Ok(outside)
    }

    /// `state list` prints one resource address per line; it reads the
    /// state file alone, so it runs in the state directory, where no module is.
    async fn state(&self, name: &str, binary: &str, iac: &str) -> anyhow::Result<Vec<String>> {
        let file = self.state_file(name);
        if !file.exists() {
            return Ok(Vec::new());
        }
        let mut list = Cmd::new(binary).args([
            "state".into(),
            "list".into(),
            "-no-color".into(),
            format!("-state={}", file.display()),
        ]);
        list.env.insert("TF_IN_AUTOMATION".into(), "1".into());
        list.dir = Some(self.state_dir.clone());
        let out = self
            .launcher
            .run(&list)
            .await?
            .check(&format!("{iac} state list"))?;
        Ok(out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// `version -json` prints `{"terraform_version": "1.13.11", ...}` (as
    /// tofu names it too).
    async fn version(&self, binary: &str) -> anyhow::Result<String> {
        let mut cmd = Cmd::new(binary).args(["version", "-json"]);
        cmd.env.insert("TF_IN_AUTOMATION".into(), "1".into());
        let out = self
            .launcher
            .run(&cmd)
            .await?
            .check(&format!("{binary} version"))?;
        let json: Value = serde_json::from_str(&out.stdout)
            .map_err(|_| anyhow!("{binary} version -json printed no JSON"))?;
        json["terraform_version"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("{binary} version -json printed no terraform_version"))
    }

    /// The state file and the backup tofu keeps beside it.
    async fn remove_state(&self, name: &str) -> anyhow::Result<()> {
        let file = self.state_file(name);
        let backup = PathBuf::from(format!("{}.backup", file.display()));
        for path in [file, backup] {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e).with_context(|| format!("removing {}", path.display()));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Extracts the stack's `sandcastle` output from `output -json`.
///
/// `output -json` prints every root output as
/// `{"<name>": {"sensitive", "type", "value"}}`.
///
/// # Errors
///
/// When the output is missing or malformed. An error names the field and the type it expects, never the value read:
/// an output may be sensitive, and the error is kept in the history.
pub fn parse_output(text: &str) -> anyhow::Result<StackOutput> {
    let outputs: Value =
        serde_json::from_str(text).map_err(|_| anyhow!("output -json printed no JSON"))?;
    let value = &outputs["sandcastle"]["value"];
    if !value.is_object() {
        bail!("the stack has no `sandcastle` output");
    }
    let urls = match &value["urls"] {
        Value::Null => BTreeMap::new(),
        urls => serde_json::from_value(urls.clone())
            .map_err(|_| anyhow!("sandcastle.urls: expected an object of strings"))?,
    };
    let migrate = match &value["migrate"] {
        Value::Null => Vec::new(),
        jobs => serde_json::from_value(jobs.clone())
            .map_err(|_| anyhow!("sandcastle.migrate: expected a list of strings"))?,
    };
    let mut probes = Vec::new();
    for probe in value["probes"].as_array().into_iter().flatten() {
        let url = probe["url"]
            .as_str()
            .context("sandcastle.probes: expected a string url")?;
        let status = match probe["status"].as_array() {
            Some(codes) => codes
                .iter()
                .map(|c| c.as_u64().and_then(|c| u16::try_from(c).ok()))
                .collect::<Option<_>>()
                .context("sandcastle.probes: expected a status list of HTTP codes")?,
            None => vec![200],
        };
        let timeout = match probe["timeout"].as_str() {
            Some(t) => parse_duration(t)
                .map_err(|_| anyhow!("sandcastle.probes: expected a timeout such as 30s"))?,
            None => DEFAULT_PROBE_TIMEOUT,
        };
        probes.push(Probe {
            url: url.into(),
            status,
            contains: probe["contains"].as_str().map(str::to_owned),
            timeout,
        });
    }
    Ok(StackOutput {
        urls,
        migrate,
        probes,
    })
}

#[cfg(test)]
mod tests;
