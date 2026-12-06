//! Running the stack with tofu or terraform (PRD §9.2), the binary the
//! request names, on the local backend: one state
//! file per staging, the §9.1 inputs as variables, the config's `env` as the
//! environment, and the `sandcastle` output read back; destroy with the same
//! module and inputs, and the state's resources listed with `state list`;
//! containers outside the state found by reading its file.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, anyhow, bail};
use async_trait::async_trait;
pub use sandcastle_core::config::parse_duration;
use sandcastle_core::{
    process::{Cmd, Launcher, ToolFailed},
    providers::{ApplyRequest, IacRunner, Labelled, Logged, Probe, StackOutput},
    staging::{ADDRESS, Outside},
};
use serde_json::Value;

/// How long a probe may take when the stack gives no `timeout`.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Tofu {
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
}

impl Tofu {
    /// The plugin cache of the request's runs: the shared one for `tofu`;
    /// for `terraform` the execution's own, `<work>/plugins`.
    #[must_use]
    pub fn cache(&self, request: &ApplyRequest) -> PathBuf {
        match request.iac.as_str() {
            "terraform" => request.work.join("plugins"),
            _ => self.plugin_cache.clone(),
        }
    }

    /// A command of the request's binary. The cache is set explicitly, over
    /// any `TF_PLUGIN_CACHE_DIR` of the host or of the config's `env`.
    fn cmd(&self, request: &ApplyRequest, args: &[&str]) -> Cmd {
        let mut cmd = Cmd::new(&request.binary)
            .args([format!("-chdir={}", request.dir.display())])
            .args(args.iter().copied());
        cmd.env = request.env.clone();
        cmd.env.insert("TF_IN_AUTOMATION".into(), "1".into());
        cmd.env.insert(
            "TF_PLUGIN_CACHE_DIR".into(),
            self.cache(request).display().to_string(),
        );
        cmd
    }

    fn state_file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.tfstate"))
    }

    /// The command that imports the container `id` at `<address>` into the
    /// staging's state as the apply of `request` would run, for a POSIX
    /// shell: `init`, then `import`, each run by `env` with the apply's
    /// environment, every word quoted.
    #[must_use]
    pub fn import_command(&self, request: &ApplyRequest, id: &str) -> String {
        let state = format!("-state={}", self.state_file(&request.inputs.name).display());
        let init = self.cmd(request, &["init", "-input=false"]);
        let import = self
            .cmd(request, &["import", "-input=false", &state])
            .args(vars(&request.inputs))
            .args([ADDRESS, id]);
        let line = |cmd: &Cmd| {
            // Operands of `env`, not shell assignments: a name the process
            // environment takes, such as `TF_VAR_external-port`, is no
            // assignment to a shell.
            let env = cmd.env.iter().map(|(k, v)| format!("{k}={v}"));
            let program = std::iter::once(cmd.program.display().to_string());
            let words = env.chain(program).chain(cmd.args.iter().cloned());
            let words = std::iter::once("env".to_owned()).chain(words.map(|w| quote(&w)));
            words.collect::<Vec<_>>().join(" ")
        };
        format!("{} && {}", line(&init), line(&import))
    }

    /// `init`, then `verb` (apply or destroy) with the state and the inputs;
    /// returns the state argument and the output of both.
    async fn run(&self, request: &ApplyRequest, verb: &str) -> anyhow::Result<(String, String)> {
        std::fs::create_dir_all(&self.state_dir)?;
        std::fs::create_dir_all(self.cache(request))?;
        let (iac, inputs) = (&request.iac, &request.inputs);
        let state = format!("-state={}", self.state_file(&inputs.name).display());
        let init = self.cmd(request, &["init", "-input=false", "-no-color"]);
        let init = self
            .launcher
            .run(&init)
            .await?
            .check(&format!("{iac} init"))?;
        let run = self
            .cmd(
                request,
                &[verb, "-auto-approve", "-input=false", "-no-color", &state],
            )
            .args(vars(inputs));
        let init = init.combined();
        let ran = self.launcher.run(&run).await?;
        let output = format!("{init}{}", ran.combined());
        if !ran.success() {
            return Err(ToolFailed {
                message: format!("{iac} {verb} failed"),
                output,
            }
            .into());
        }
        Ok((state, output))
    }
}

/// The §9.1 inputs as `-var` arguments.
fn vars(inputs: &sandcastle_core::providers::StackInputs) -> [String; 8] {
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
/// Each instance's `id` attribute. Data sources and other resources do not
/// count. Nothing else of the state is kept: it holds sensitive values.
///
/// # Errors
///
/// When the state is no JSON of format version 4.
pub fn held_containers(state: &str) -> anyhow::Result<BTreeSet<String>> {
    let state: Value =
        serde_json::from_str(state).map_err(|_| anyhow!("the state file holds no JSON"))?;
    anyhow::ensure!(
        state["version"] == 4,
        "the state file is not of format version 4"
    );
    let resources = state["resources"].as_array().into_iter().flatten();
    Ok(resources
        .filter(|r| r["mode"] == "managed" && r["type"] == "docker_container")
        .flat_map(|r| r["instances"].as_array().into_iter().flatten())
        .filter_map(|i| i["attributes"]["id"].as_str().map(str::to_owned))
        .collect())
}

fn json(map: &BTreeMap<String, String>) -> String {
    // A JSON object of strings is also an HCL object, as `-var` reads it.
    serde_json::to_string(map).expect("a map of strings serializes")
}

#[async_trait]
impl IacRunner for Tofu {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        let (state, output) = self.run(request, "apply").await?;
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

    async fn destroy(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        self.run(request, "destroy").await.map(|(_, output)| output)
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
                import: self.import_command(request, &c.id),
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

/// Reads the `sandcastle` output (PRD §9.1) from `output -json`.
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
mod tests {
    use std::{path::Path, sync::Mutex};

    use sandcastle_core::{process::Output, providers::StackInputs};
    use serde_json::json;

    use super::*;

    /// Records each command and answers `output -json` with the fixture;
    /// `init` and the verb print a line each, and the verb in `fail` fails
    /// with a long output on both streams; the third field replaces the
    /// fixture.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Cmd>>, Option<&'static str>, Option<&'static str>);

    #[async_trait]
    impl Launcher for Recorder {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.0.lock().unwrap().push(cmd.clone());
            let verb = cmd.args.get(1).map_or("", String::as_str);
            if Some(verb) == self.1 {
                return Ok(Output {
                    code: Some(1),
                    stdout: format!("EARLY-STDOUT\n{}", "progress\n".repeat(100)),
                    stderr: "Error: container exited immediately\nLATE-STDERR\n".into(),
                });
            }
            let stdout = if cmd.args.iter().any(|a| a == "output") {
                self.2.unwrap_or(FIXTURE).into()
            } else if cmd.args.first().is_some_and(|a| a == "version") {
                r#"{"terraform_version": "1.13.11", "platform": "linux_arm64"}"#.into()
            } else if cmd.args.first().is_some_and(|a| a == "state") {
                "docker_container.hello\ndocker_container.web\n".into()
            } else {
                format!("tofu {verb} ran\n")
            };
            Ok(Output {
                code: Some(0),
                stdout,
                stderr: String::new(),
            })
        }

        async fn spawn(&self, _: &Cmd, _: &Path) -> anyhow::Result<String> {
            unreachable!("tofu runs to its end")
        }
    }

    /// `tofu output -json` as its documentation shows it: every root output
    /// with `sensitive`, `type` and `value`.
    const FIXTURE: &str = r#"{
  "other": {"sensitive": false, "type": "string", "value": "x"},
  "sandcastle": {
    "sensitive": false,
    "type": ["object", {
      "migrate": ["tuple", ["string", "string"]],
      "probes": ["tuple", [["object", {"contains": "string", "status": ["tuple", ["number"]], "timeout": "string", "url": "string"}]]],
      "urls": ["object", {"hello": "string"}]
    }],
    "value": {
      "migrate": ["demo-migrate", "demo-seed"],
      "probes": [{"contains": "3f9c", "status": [200, 204], "timeout": "1m30s", "url": "http://localhost:49153/health"}],
      "urls": {"hello": "http://localhost:49153"}
    }
  }
}"#;

    #[test]
    fn the_output_fixture_gives_urls_and_probes() {
        let output = parse_output(FIXTURE).unwrap();
        assert_eq!(output.urls["hello"], "http://localhost:49153");
        assert_eq!(output.migrate, ["demo-migrate", "demo-seed"]);
        assert_eq!(
            output.probes,
            [Probe {
                url: "http://localhost:49153/health".into(),
                status: vec![200, 204],
                contains: Some("3f9c".into()),
                timeout: Duration::from_secs(90),
            }]
        );
        assert!(parse_output(r#"{"other": {"value": 1}}"#).is_err());
    }

    fn request() -> ApplyRequest {
        ApplyRequest {
            binary: "/opt/tofu-a".into(),
            iac: "tofu".into(),
            work: "/work/demo/1/a1".into(),
            dir: "/work/stack/stack".into(),
            inputs: StackInputs {
                name: "demo".into(),
                images: BTreeMap::from([("hello".into(), "img:1".into())]),
                assets: BTreeMap::new(),
                refs: BTreeMap::from([("hello".into(), "3f9c".into())]),
            },
            env: BTreeMap::from([("TF_VAR_instance".into(), "epic-a".into())]),
        }
    }

    fn tofu(launcher: Arc<Recorder>, data: &Path) -> Tofu {
        Tofu {
            launcher,
            state_dir: data.join("state"),
            plugin_cache: data.join("plugins"),
        }
    }

    #[tokio::test]
    async fn destroy_runs_with_the_apply_inputs_and_state_lists_the_state() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = tofu(launcher.clone(), data.path());
        // No state file: nothing is listed and tofu does not run.
        assert_eq!(
            tofu.state("demo", "/opt/tofu-a", "tofu").await.unwrap(),
            Vec::<String>::new()
        );
        assert!(launcher.0.lock().unwrap().is_empty());

        tofu.destroy(&request()).await.unwrap();
        let state = tofu.state_dir.join("demo.tfstate");
        std::fs::write(&state, "{}").unwrap();
        std::fs::write(tofu.state_dir.join("demo.tfstate.backup"), "{}").unwrap();
        std::fs::write(tofu.state_dir.join("demo-2.tfstate"), "{}").unwrap();
        assert_eq!(
            tofu.state("demo", "/opt/tofu-a", "tofu").await.unwrap(),
            ["docker_container.hello", "docker_container.web"]
        );

        let cmds = launcher.0.lock().unwrap().clone();
        let state_arg = format!("-state={}", state.display());
        let destroy = &cmds[1];
        assert_eq!(cmds[0].args[1], "init");
        assert_eq!(
            destroy.args[..3],
            ["-chdir=/work/stack/stack", "destroy", "-auto-approve"]
        );
        assert!(destroy.args.contains(&state_arg));
        assert!(destroy.args.contains(&"name=demo".to_owned()));
        assert!(
            destroy
                .args
                .contains(&r#"refs={"hello":"3f9c"}"#.to_owned())
        );
        assert_eq!(destroy.env["TF_VAR_instance"], "epic-a");
        let list = &cmds[2];
        // every run is of the executable named
        assert!(cmds.iter().all(|c| c.program == Path::new("/opt/tofu-a")));
        assert_eq!(list.args, ["state", "list", "-no-color", &state_arg]);
        assert_eq!(list.dir.as_deref(), Some(tofu.state_dir.as_path()));

        tofu.remove_state("demo").await.unwrap();
        assert!(!state.exists());
        assert!(!tofu.state_dir.join("demo.tfstate.backup").exists());
        assert!(tofu.state_dir.join("demo-2.tfstate").exists());
        tofu.remove_state("demo").await.unwrap();
    }

    #[tokio::test]
    async fn the_version_is_the_one_the_named_executable_reports() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = tofu(launcher.clone(), data.path());
        assert_eq!(tofu.version("/opt/tofu-b").await.unwrap(), "1.13.11");
        let cmds = launcher.0.lock().unwrap();
        assert_eq!(cmds[0].program, Path::new("/opt/tofu-b"));
        assert_eq!(cmds[0].args, ["version", "-json"]);
    }

    #[tokio::test]
    async fn apply_passes_the_stack_inputs_and_the_config_env() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = tofu(launcher.clone(), data.path());
        let output = tofu.apply(&request()).await.unwrap();
        assert_eq!(output.value.urls["hello"], "http://localhost:49153");
        // the init and apply runs' output, never that of `output -json`
        assert_eq!(output.output, "tofu init ran\ntofu apply ran\n");

        let cmds = launcher.0.lock().unwrap().clone();
        let verbs: Vec<&str> = cmds.iter().map(|c| c.args[1].as_str()).collect();
        assert_eq!(verbs, ["init", "apply", "output"]);
        let state = format!("-state={}", tofu.state_dir.join("demo.tfstate").display());
        for cmd in &cmds {
            assert_eq!(cmd.program, Path::new("/opt/tofu-a"));
            assert_eq!(cmd.args[0], "-chdir=/work/stack/stack");
            assert_eq!(cmd.env["TF_VAR_instance"], "epic-a");
        }
        let apply = &cmds[1].args;
        assert!(apply.contains(&state) && cmds[2].args.contains(&state));
        let vars: Vec<&str> = apply
            .windows(2)
            .filter(|w| w[0] == "-var")
            .map(|w| w[1].as_str())
            .collect();
        assert_eq!(
            vars,
            [
                "name=demo",
                r#"images={"hello":"img:1"}"#,
                "assets={}",
                r#"refs={"hello":"3f9c"}"#,
            ]
        );
    }

    #[tokio::test]
    async fn a_failed_run_returns_its_whole_output_stdout_then_stderr() {
        for verb in ["apply", "destroy"] {
            let launcher = Arc::new(Recorder(Mutex::default(), Some(verb), None));
            let data = tempfile::tempdir().unwrap();
            let tofu = tofu(launcher.clone(), data.path());
            let e = if verb == "apply" {
                tofu.apply(&request()).await.unwrap_err()
            } else {
                tofu.destroy(&request()).await.unwrap_err()
            };
            let failed = e.downcast_ref::<ToolFailed>().unwrap();
            assert_eq!(failed.message, format!("tofu {verb} failed"));
            assert!(
                failed.output.starts_with("tofu init ran\nEARLY-STDOUT\n"),
                "{}",
                failed.output
            );
            assert!(failed.output.ends_with("exited immediately\nLATE-STDERR\n"));
            assert_eq!(failed.output.matches("progress").count(), 100);
        }
        // a failing `output -json` keeps none of its output, only the runs'
        let launcher = Arc::new(Recorder(Mutex::default(), Some("output"), None));
        let data = tempfile::tempdir().unwrap();
        let e = tofu(launcher.clone(), data.path())
            .apply(&request())
            .await
            .unwrap_err();
        let failed = e.downcast_ref::<ToolFailed>().unwrap();
        assert_eq!(failed.message, "tofu output -json failed");
        assert_eq!(failed.output, "tofu init ran\ntofu apply ran\n");
        // a failing init stops the run with init's output
        let launcher = Arc::new(Recorder(Mutex::default(), Some("init"), None));
        let data = tempfile::tempdir().unwrap();
        let e = tofu(launcher.clone(), data.path())
            .apply(&request())
            .await
            .unwrap_err();
        let failed = e.downcast_ref::<ToolFailed>().unwrap();
        assert_eq!(failed.message, "tofu init failed");
        assert!(failed.output.starts_with("EARLY-STDOUT\n"));
        assert_eq!(launcher.0.lock().unwrap().len(), 1);
    }

    /// Terraform's cache is not safe for concurrent use: two Terraform
    /// executions' init, apply and destroy each set the cache under their
    /// own work directory, which exists before init, over a shared
    /// `TF_PLUGIN_CACHE_DIR` preset; `OpenTofu`'s set the shared one.
    #[tokio::test]
    async fn each_terraform_execution_has_its_own_plugin_cache_and_tofu_shares_one() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = tofu(launcher.clone(), data.path());
        let shared = tofu.plugin_cache.display().to_string();
        let terraform = |execution: &str| {
            let mut request = request();
            request.binary = "/opt/terraform".into();
            request.iac = "terraform".into();
            request.work = data.path().join("work/demo/1").join(execution);
            request
                .env
                .insert("TF_PLUGIN_CACHE_DIR".into(), shared.clone());
            request
        };
        let (a, b) = (terraform("a1"), terraform("b2"));
        tofu.apply(&a).await.unwrap();
        tofu.destroy(&b).await.unwrap();
        tofu.destroy(&a).await.unwrap();
        tofu.apply(&request()).await.unwrap();
        let cmds = launcher.0.lock().unwrap().clone();
        let caches: Vec<(&str, &str)> = cmds
            .iter()
            .map(|c| (c.args[1].as_str(), c.env["TF_PLUGIN_CACHE_DIR"].as_str()))
            .collect();
        let own = |r: &ApplyRequest| r.work.join("plugins").display().to_string();
        let (a, b) = (own(&a), own(&b));
        assert_eq!(
            caches,
            [
                ("init", a.as_str()),
                ("apply", a.as_str()),
                ("output", a.as_str()),
                ("init", b.as_str()),
                ("destroy", b.as_str()),
                ("init", a.as_str()),
                ("destroy", a.as_str()),
                ("init", shared.as_str()),
                ("apply", shared.as_str()),
                ("output", shared.as_str()),
            ]
        );
        assert!(Path::new(&a).is_dir() && Path::new(&b).is_dir());
    }

    #[tokio::test]
    async fn a_terraform_runs_messages_name_terraform() {
        let launcher = Arc::new(Recorder(Mutex::default(), Some("init"), None));
        let data = tempfile::tempdir().unwrap();
        let mut request = request();
        request.iac = "terraform".into();
        request.work = data.path().join("work");
        let e = tofu(launcher, data.path())
            .apply(&request)
            .await
            .unwrap_err();
        assert_eq!(
            e.downcast_ref::<ToolFailed>().unwrap().message,
            "terraform init failed"
        );
        let launcher = Arc::new(Recorder(Mutex::default(), Some("destroy"), None));
        let e = tofu(launcher, data.path())
            .destroy(&request)
            .await
            .unwrap_err();
        assert_eq!(
            e.downcast_ref::<ToolFailed>().unwrap().message,
            "terraform destroy failed"
        );
    }

    /// A state of format version 4 as `OpenTofu` writes it: the notice's
    /// container in a child module, a data source and an image carrying
    /// the stray's id, and a root container.
    fn state(stray: &str) -> String {
        json!({
            "version": 4,
            "terraform_version": "1.13.11",
            "serial": 7,
            "lineage": "0d9c3f0e-0000-4000-8000-000000000000",
            "outputs": {"sandcastle": {"value": {"urls": {}}, "type": "dynamic", "sensitive": true}},
            "resources": [
                {"module": "module.notice", "mode": "managed", "type": "docker_container", "name": "notice",
                 "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
                 "instances": [{"schema_version": 2, "attributes": {"id": "a".repeat(64), "name": "sandcastle_epic-a_demo_notice"}, "sensitive_attributes": []}]},
                {"mode": "data", "type": "docker_container", "name": "seen",
                 "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
                 "instances": [{"schema_version": 0, "attributes": {"id": stray, "name": "x"}}]},
                {"mode": "managed", "type": "docker_image", "name": "web",
                 "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
                 "instances": [{"schema_version": 0, "attributes": {"id": stray}}]},
                {"mode": "managed", "type": "docker_container", "name": "web",
                 "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
                 "instances": [{"index_key": 0, "schema_version": 2, "attributes": {"id": "b".repeat(64), "name": "sandcastle_epic-a_demo_web"}}]}
            ]
        })
        .to_string()
    }

    #[test]
    fn the_state_holds_its_managed_containers_in_any_module_and_nothing_else_with_their_ids() {
        let stray = "c".repeat(64);
        let held = held_containers(&state(&stray)).unwrap();
        assert_eq!(held, BTreeSet::from(["a".repeat(64), "b".repeat(64)]));
        assert!(held_containers(r#"{"version": 3, "resources": []}"#).is_err());
        assert!(held_containers("not json").is_err());
    }

    fn labelled(name: &str, id: &str) -> Labelled {
        Labelled {
            name: name.into(),
            id: id.into(),
        }
    }

    /// The containers outside the state come from its file alone: no `init`,
    /// no `apply`, no command at all; a renamed container is held by its
    /// id, and one with a held container's name but another id is not.
    #[tokio::test]
    async fn a_container_outside_the_state_is_found_with_no_command_run() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = tofu(launcher.clone(), data.path());
        let stray = "c".repeat(64);
        let found = [
            labelled("renamed", &"a".repeat(64)),
            labelled("sandcastle_epic-a_demo_web", &"d".repeat(64)),
            labelled("stray", &stray),
        ];
        // no state file: every one is outside
        let outside = tofu.outside(&request(), &found).await.unwrap();
        assert_eq!(outside.len(), 3);
        std::fs::create_dir_all(&tofu.state_dir).unwrap();
        std::fs::write(tofu.state_dir.join("demo.tfstate"), state(&stray)).unwrap();
        let outside = tofu.outside(&request(), &found).await.unwrap();
        let named: Vec<_> = outside.iter().map(|o| (&*o.name, &*o.id)).collect();
        assert_eq!(
            named,
            [
                ("sandcastle_epic-a_demo_web", "d".repeat(64).as_str()),
                ("stray", stray.as_str())
            ]
        );
        assert_eq!(outside[1].import, tofu.import_command(&request(), &stray));
        assert!(launcher.0.lock().unwrap().is_empty());
        assert!(tofu.plugin_cache.is_dir());
    }

    /// With a config whose `env` holds a variable the stack requires, the
    /// printed command, split as a POSIX shell splits it, sets the apply's
    /// environment and runs `init` and `import` of the apply's executable
    /// with its directory, state and inputs, the placeholder and the id.
    #[tokio::test]
    async fn the_import_command_splits_into_the_apply_s_environment_directory_state_and_inputs() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = tofu(launcher.clone(), data.path());
        let mut request = request();
        request.dir = "/work/demo/2/a b/stack/it's".into();
        request
            .env
            .insert("TF_VAR_greeting".into(), "hello $USER; `x` \"y\"".into());
        // a variable `external-port` of the stack: no name a shell assigns
        request
            .env
            .insert("TF_VAR_external-port".into(), "8080".into());
        tofu.apply(&request).await.unwrap();
        let apply = launcher.0.lock().unwrap()[1].clone();
        let id = "c".repeat(64);
        let words = shlex::split(&tofu.import_command(&request, &id)).unwrap();
        let parts: Vec<&[String]> = words.split(|w| w == "&&").collect();
        assert_eq!(parts.len(), 2, "{words:?}");
        let split = |part: &[String]| {
            assert_eq!(part[0], "env");
            let part = &part[1..];
            let at = part.iter().position(|w| !w.contains('=')).unwrap();
            let env: BTreeMap<String, String> = part[..at]
                .iter()
                .map(|a| a.split_once('=').unwrap())
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect();
            (env, part[at].clone(), part[at + 1..].to_vec())
        };
        let (env, program, init) = split(parts[0]);
        assert_eq!(env, apply.env);
        assert_eq!(program, request.binary);
        assert_eq!(init[..2], [&apply.args[0], "init"]);
        let (env, program, import) = split(parts[1]);
        assert_eq!(env, apply.env);
        assert_eq!(program, request.binary);
        assert_eq!(import[..2], [&apply.args[0], "import"]);
        let state = apply
            .args
            .iter()
            .find(|a| a.starts_with("-state="))
            .unwrap();
        assert!(import.contains(state));
        let vars = |args: &[String]| -> Vec<String> {
            let at = args.iter().position(|a| a == "-var").unwrap();
            args[at..at + 8].to_vec()
        };
        assert_eq!(vars(&import), vars(&apply.args));
        assert_eq!(import[import.len() - 2..], [ADDRESS, id.as_str()]);
        assert_eq!(words.iter().filter(|w| w.contains(ADDRESS)).count(), 1);
    }

    /// A malformed field of a sensitive output: the error names the field
    /// and the type it expects, and neither it nor the output holds the value.
    #[tokio::test]
    async fn a_malformed_sensitive_output_is_named_without_its_value() {
        let cases = [
            (r#"{"migrate": "SECRET-1"}"#, "sandcastle.migrate"),
            (r#"{"urls": {"hello": ["SECRET-1"]}}"#, "sandcastle.urls"),
            (
                r#"{"probes": [{"url": "SECRET-1", "timeout": "SECRET-1"}]}"#,
                "timeout",
            ),
            (
                r#"{"probes": [{"url": "u", "status": ["SECRET-1"]}]}"#,
                "status",
            ),
        ];
        for (value, field) in cases {
            let fixture = format!(
                r#"{{"sandcastle": {{"sensitive": true, "type": "dynamic", "value": {value}}}}}"#
            );
            let launcher = Arc::new(Recorder(Mutex::default(), None, Some(fixture.leak())));
            let data = tempfile::tempdir().unwrap();
            let e = tofu(launcher, data.path())
                .apply(&request())
                .await
                .unwrap_err();
            let failed = e.downcast_ref::<ToolFailed>().unwrap();
            assert!(failed.message.contains(field), "{}", failed.message);
            assert!(failed.message.contains("expected"), "{}", failed.message);
            assert!(!format!("{e:#}{e:?}").contains("SECRET"), "{e:#}");
            assert_eq!(failed.output, "tofu init ran\ntofu apply ran\n");
        }
    }
}
