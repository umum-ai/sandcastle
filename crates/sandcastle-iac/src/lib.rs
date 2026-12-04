//! Running the stack with tofu (PRD §9.2) on the local backend: one state
//! file per staging, the §9.1 inputs as variables, the config's `env` as the
//! environment, and the `sandcastle` output read back.

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, bail};
use async_trait::async_trait;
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
}

fn json(map: &BTreeMap<String, String>) -> String {
    // A JSON object of strings is also an HCL object, as `-var` reads it.
    serde_json::to_string(map).expect("a map of strings serializes")
}

#[async_trait]
impl IacRunner for Tofu {
    async fn apply(&self, request: &ApplyRequest) -> anyhow::Result<StackOutput> {
        std::fs::create_dir_all(&self.state_dir)?;
        std::fs::create_dir_all(&self.plugin_cache)?;
        let inputs = &request.inputs;
        let state = format!(
            "-state={}",
            self.state_dir
                .join(format!("{}.tfstate", inputs.name))
                .display()
        );
        let init = self.cmd(request, &["init", "-input=false", "-no-color"]);
        self.launcher.run(&init).await?.check("tofu init")?;
        let apply = self
            .cmd(
                request,
                &[
                    "apply",
                    "-auto-approve",
                    "-input=false",
                    "-no-color",
                    &state,
                ],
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
        self.launcher.run(&apply).await?.check("tofu apply")?;
        let output = self.cmd(request, &["output", "-json", "-no-color", &state]);
        let output = self.launcher.run(&output).await?.check("tofu output")?;
        parse_output(&output.stdout)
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

/// A duration as `90s`, `1m30s`, `500ms` or `1h`.
pub fn parse_duration(text: &str) -> anyhow::Result<Duration> {
    let mut total = Duration::ZERO;
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let number: u64 = rest[..digits].parse().context("a number")?;
        rest = &rest[digits..];
        let unit = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        total += match &rest[..unit] {
            "ms" => Duration::from_millis(number),
            "s" => Duration::from_secs(number),
            "m" => Duration::from_secs(number * 60),
            "h" => Duration::from_secs(number * 3600),
            other => bail!("unit {other:?}"),
        };
        rest = &rest[unit..];
    }
    if text.is_empty() {
        bail!("empty");
    }
    Ok(total)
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

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("1h2m3s").unwrap(), Duration::from_secs(3723));
        for bad in ["", "30", "s", "3d", "-1s"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn apply_passes_the_stack_inputs_and_the_config_env() {
        let launcher = Arc::new(Recorder::default());
        let data = tempfile::tempdir().unwrap();
        let tofu = Tofu {
            launcher: launcher.clone(),
            binary: "tofu".into(),
            state_dir: data.path().join("state"),
            plugin_cache: data.path().join("plugins"),
        };
        let request = ApplyRequest {
            dir: "/work/stack/stack".into(),
            inputs: StackInputs {
                name: "demo".into(),
                images: BTreeMap::from([("hello".into(), "img:1".into())]),
                assets: BTreeMap::new(),
                refs: BTreeMap::from([("hello".into(), "3f9c".into())]),
            },
            env: BTreeMap::from([("TF_VAR_instance".into(), "epic-a".into())]),
        };
        let output = tofu.apply(&request).await.unwrap();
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
