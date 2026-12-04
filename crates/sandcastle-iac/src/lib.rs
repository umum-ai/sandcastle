//! Running the stack with tofu (PRD §9.2) on the local backend: one state
//! file per staging, the §9.1 inputs as variables, the config's `env` as the
//! environment, and the `sandcastle` output read back; destroy with the same
//! module and inputs, and the state's resources listed with `state list`.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use async_trait::async_trait;
pub use sandcastle_core::config::parse_duration;
use sandcastle_core::{
    process::{Cmd, Launcher},
    providers::{ApplyRequest, IacRunner, Probe, StackOutput},
};
use serde_json::Value;

/// How long a probe may take when the stack gives no `timeout`.
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(60);

pub struct Tofu {
    pub launcher: Arc<dyn Launcher>,
    /// `tofu` or a path to it.
    pub binary: String,
    /// Holds `<name>.tfstate` of each staging.
    pub state_dir: PathBuf,
    /// Providers are downloaded once per instance.
    pub plugin_cache: PathBuf,
}

impl Tofu {
    fn cmd(&self, request: &ApplyRequest, args: &[&str]) -> Cmd {
        let mut cmd = Cmd::new(&self.binary)
            .args([format!("-chdir={}", request.dir.display())])
            .args(args.iter().copied());
        cmd.env = request.env.clone();
        cmd.env.insert("TF_IN_AUTOMATION".into(), "1".into());
        cmd.env.insert(
            "TF_PLUGIN_CACHE_DIR".into(),
            self.plugin_cache.display().to_string(),
        );
        cmd
    }

    fn state_file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.tfstate"))
    }

    /// `init`, then `verb` (apply or destroy) with the state and the inputs.
    async fn run(&self, request: &ApplyRequest, verb: &str) -> anyhow::Result<String> {
        std::fs::create_dir_all(&self.state_dir)?;
        std::fs::create_dir_all(&self.plugin_cache)?;
        let inputs = &request.inputs;
        let state = format!("-state={}", self.state_file(&inputs.name).display());
        let init = self.cmd(request, &["init", "-input=false", "-no-color"]);
        self.launcher.run(&init).await?.check("tofu init")?;
        let run = self
            .cmd(
                request,
                &[verb, "-auto-approve", "-input=false", "-no-color", &state],
            )
            .args([
                "-var".into(),
                format!("name={}", inputs.name),
                "-var".into(),
                format!("images={}", json(&inputs.images)),
                "-var".into(),
                format!("assets={}", json(&inputs.assets)),
                "-var".into(),
                format!("refs={}", json(&inputs.refs)),
            ]);
        self.launcher
            .run(&run)
            .await?
            .check(&format!("tofu {verb}"))?;
        Ok(state)
    }
}

fn json(map: &BTreeMap<String, String>) -> String {
    // A JSON object of strings is also an HCL object, as `-var` reads it.
    serde_json::to_string(map).expect("a map of strings serializes")
}

#[async_trait]
impl IacRunner for Tofu {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<StackOutput> {
        let state = self.run(request, "apply").await?;
        let output = self.cmd(request, &["output", "-json", "-no-color", &state]);
        let output = self.launcher.run(&output).await?.check("tofu output")?;
        parse_output(&output.stdout)
    }

    async fn destroy(&self, request: &ApplyRequest) -> anyhow::Result<()> {
        self.run(request, "destroy").await.map(drop)
    }

    /// `tofu state list` prints one resource address per line; it reads the
    /// state file alone, so it runs in the state directory, where no module is.
    async fn state(&self, name: &str) -> anyhow::Result<Vec<String>> {
        let file = self.state_file(name);
        if !file.exists() {
            return Ok(Vec::new());
        }
        let mut list = Cmd::new(&self.binary).args([
            "state".into(),
            "list".into(),
            "-no-color".into(),
            format!("-state={}", file.display()),
        ]);
        list.env.insert("TF_IN_AUTOMATION".into(), "1".into());
        list.dir = Some(self.state_dir.clone());
        let out = self.launcher.run(&list).await?.check("tofu state list")?;
        Ok(out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect())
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

/// Reads the `sandcastle` output (PRD §9.1) from `tofu output -json`, which
/// prints every root output as `{"<name>": {"sensitive", "type", "value"}}`.
pub fn parse_output(text: &str) -> anyhow::Result<StackOutput> {
    let outputs: Value = serde_json::from_str(text).context("tofu output -json")?;
    let value = &outputs["sandcastle"]["value"];
    if !value.is_object() {
        bail!("the stack has no `sandcastle` output");
    }
    let urls = match &value["urls"] {
        Value::Null => BTreeMap::new(),
        urls => serde_json::from_value(urls.clone()).context("sandcastle.urls")?,
    };
    let mut probes = Vec::new();
    for probe in value["probes"].as_array().into_iter().flatten() {
        let url = probe["url"].as_str().context("a probe without url")?;
        let status = match probe["status"].as_array() {
            Some(codes) => codes
                .iter()
                .map(|c| c.as_u64().and_then(|c| u16::try_from(c).ok()))
                .collect::<Option<_>>()
                .context("probe status")?,
            None => vec![200],
        };
        let timeout = match probe["timeout"].as_str() {
            Some(t) => parse_duration(t).with_context(|| format!("probe timeout {t:?}"))?,
            None => DEFAULT_PROBE_TIMEOUT,
        };
        probes.push(Probe {
            url: url.into(),
            status,
            contains: probe["contains"].as_str().map(str::to_owned),
            timeout,
        });
    }
    Ok(StackOutput { urls, probes })
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::Mutex};

    use sandcastle_core::{process::Output, providers::StackInputs};

    use super::*;

    /// Records each command and answers `output -json` with the fixture.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<Cmd>>);

    #[async_trait]
    impl Launcher for Recorder {
        async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
            self.0.lock().unwrap().push(cmd.clone());
            let stdout = if cmd.args.iter().any(|a| a == "output") {
                FIXTURE.into()
            } else if cmd.args.first().is_some_and(|a| a == "state") {
                "docker_container.hello\ndocker_container.web\n".into()
            } else {
                String::new()
            };
            Ok(Output {
                success: true,
                stdout,
                stderr: String::new(),
            })
        }

        async fn spawn(&self, _: &Cmd, _: &Path) -> anyhow::Result<()> {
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
      "migrate": ["tuple", []],
      "probes": ["tuple", [["object", {"contains": "string", "status": ["tuple", ["number"]], "timeout": "string", "url": "string"}]]],
      "urls": ["object", {"hello": "string"}]
    }],
    "value": {
      "migrate": [],
      "probes": [{"contains": "3f9c", "status": [200, 204], "timeout": "1m30s", "url": "http://localhost:49153/health"}],
      "urls": {"hello": "http://localhost:49153"}
    }
  }
}"#;

    #[test]
    fn the_output_fixture_gives_urls_and_probes() {
        let output = parse_output(FIXTURE).unwrap();
        assert_eq!(output.urls["hello"], "http://localhost:49153");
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
            binary: "tofu".into(),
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
        assert!(tofu.state("demo").await.unwrap().is_empty());
        assert!(launcher.0.lock().unwrap().is_empty());

        tofu.destroy(&request()).await.unwrap();
        let state = tofu.state_dir.join("demo.tfstate");
        std::fs::write(&state, "{}").unwrap();
        std::fs::write(tofu.state_dir.join("demo.tfstate.backup"), "{}").unwrap();
        std::fs::write(tofu.state_dir.join("demo-2.tfstate"), "{}").unwrap();
        assert_eq!(
            tofu.state("demo").await.unwrap(),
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
        assert_eq!(list.args, ["state", "list", "-no-color", &state_arg]);
        assert_eq!(list.dir.as_deref(), Some(tofu.state_dir.as_path()));

        tofu.remove_state("demo").await.unwrap();
        assert!(!state.exists());
        assert!(!tofu.state_dir.join("demo.tfstate.backup").exists());
        assert!(tofu.state_dir.join("demo-2.tfstate").exists());
        tofu.remove_state("demo").await.unwrap();
    }

    #[tokio::test]
    async fn apply_passes_the_stack_inputs_and_the_config_env() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = tofu(launcher.clone(), data.path());
        let output = tofu.apply(&request()).await.unwrap();
        assert_eq!(output.urls["hello"], "http://localhost:49153");

        let cmds = launcher.0.lock().unwrap();
        let verbs: Vec<&str> = cmds.iter().map(|c| c.args[1].as_str()).collect();
        assert_eq!(verbs, ["init", "apply", "output"]);
        let state = format!("-state={}", tofu.state_dir.join("demo.tfstate").display());
        for cmd in cmds.iter() {
            assert_eq!(cmd.program, Path::new("tofu"));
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
}
