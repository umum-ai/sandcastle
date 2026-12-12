//! The unit tests of the `IaC` runner.

use std::{path::Path, sync::Mutex};

use sandcastle_core::{process::Output, providers::StackInputs};
use serde_json::json;

use super::*;

mod state;
mod tofu;

/// Records each command and answers `output -json` with the fixture;
/// `init` and the verb print a line each, and the verb in `fail` fails
/// with a long output on both streams; the third field replaces the
/// fixture. As the tool does, `init` writes the dependency lock file in the
/// working directory (`-chdir`), unless `-lockfile=readonly`, and `plan`
/// fails without it there.
#[derive(Default)]
struct Recorder(Mutex<Vec<Cmd>>, Option<&'static str>, Option<&'static str>);

#[async_trait]
impl Launcher for Recorder {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.0.lock().unwrap().push(cmd.clone());
        let verb = cmd.args.get(1).map_or("", String::as_str);
        let chdir = (cmd.args.first()).and_then(|a| a.strip_prefix("-chdir="));
        // a working directory the test made (the stagings' tests name none)
        let lock = (chdir.map(Path::new).filter(|dir| dir.is_dir()))
            .map(|dir| dir.join(".terraform.lock.hcl"));
        match (verb, &lock) {
            // `-lockfile=readonly` changes no lock file
            ("init", Some(lock)) if !cmd.args.iter().any(|a| a == "-lockfile=readonly") => {
                std::fs::write(lock, "# the providers' locks\n")?;
            }
            ("plan", Some(lock)) if !lock.exists() => {
                return Ok(Output {
                    code: Some(1),
                    stdout: String::new(),
                    stderr: "Error: Inconsistent dependency lock file\n".into(),
                });
            }
            _ => {}
        }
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
        stop_at: None,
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
        secrets: BTreeMap::new(),
        read_state: Vec::new(),
        bundle: "b1".repeat(32),
    }
}

fn tofu(launcher: Arc<Recorder>, data: &Path) -> Tofu {
    Tofu {
        clock: Arc::new(sandcastle_core::clock::ManualClock::new(Duration::ZERO)),
        launcher,
        state_dir: data.join("state"),
        plugin_cache: data.join("plugins"),
        settings: "/srv/sandcastle/settings.yaml".into(),
        left_locks: None,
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

/// An import runs `init` and `import` as the apply ran them: its
/// environment (the env secrets' values among it, a hyphenated variable of
/// the stack too), directory, state and inputs, then the address and the
/// id; the command an `attention` shows for it is `sandcastle import` of
/// the bundle, holding no value.
#[tokio::test]
async fn an_import_runs_as_the_apply_and_its_command_names_the_bundle() {
    let launcher = Arc::new(Recorder::default());
    let data = tempfile::tempdir().unwrap();
    let tofu = tofu(launcher.clone(), data.path());
    let mut request = request();
    request.dir = "/work/demo/2/a b/stack/it's".into();
    request
        .env
        .insert("TF_VAR_external-port".into(), "8080".into());
    let read = sandcastle_core::providers::EnvSecret {
        secret: "demo-key".into(),
        value: "the-value".into(),
    };
    request.secrets.insert("TF_VAR_api-key".into(), read);
    tofu.apply(&request).await.unwrap();
    let (apply, applied) = {
        let ran = launcher.0.lock().unwrap();
        (ran[1].clone(), ran.len())
    };
    assert_eq!(apply.env["TF_VAR_api-key"], "the-value");
    let id = "c".repeat(64);
    tofu.import(&request, "docker_container.web", &id)
        .await
        .unwrap();
    let ran = launcher.0.lock().unwrap()[applied..].to_vec();
    let [init, import] = ran.as_slice() else {
        panic!("{ran:?}")
    };
    assert_eq!((&init.env, &import.env), (&apply.env, &apply.env));
    assert_eq!(init.args[..2], [&apply.args[0], "init"]);
    assert_eq!(import.args[..2], [&apply.args[0], "import"]);
    let state = apply.args.iter().find(|a| a.starts_with("-state="));
    assert!(import.args.contains(state.unwrap()));
    let vars = |args: &[String]| -> Vec<String> {
        let at = args.iter().position(|a| a == "-var").unwrap();
        args[at..at + 8].to_vec()
    };
    assert_eq!(vars(&import.args), vars(&apply.args));
    let tail = &import.args[import.args.len() - 2..];
    assert_eq!(tail, ["docker_container.web", id.as_str()]);

    let command = crate::import_command(&tofu.settings, &request, &id);
    assert_eq!(
        command,
        format!(
            "sandcastle import --settings /srv/sandcastle/settings.yaml --name demo --bundle {} '{ADDRESS}' {id}",
            request.bundle
        )
    );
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
