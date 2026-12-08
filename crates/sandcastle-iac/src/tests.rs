//! The unit tests of the `IaC` runner.

use std::{path::Path, sync::Mutex};

use sandcastle_core::{process::Output, providers::StackInputs};
use serde_json::json;

use super::*;

mod state;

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
        secrets: BTreeMap::new(),
        bundle: "b1".repeat(32),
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
    // in a subshell: `(` first, `)` last
    assert_eq!([&words[0], &words[words.len() - 1]], ["(", ")"]);
    let parts: Vec<&[String]> = words[1..words.len() - 1].split(|w| w == "&&").collect();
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

/// An env secret's value goes to the `IaC` process's environment alone:
/// the import command holds none and sets the variable to what the
/// secret's shell command prints when it runs, so a value changed since
/// the apply is the one the import gets; a read that fails stops it before
/// any `IaC` run.
#[tokio::test]
async fn an_import_command_reads_an_env_secret_when_it_runs() {
    use std::os::unix::fs::PermissionsExt;
    let launcher = Arc::new(Recorder::default());
    let data = tempfile::tempdir().unwrap();
    let tofu = tofu(launcher.clone(), data.path());
    let mut request = request();
    // stands for the binary: prints the variable it was given
    let binary = data.path().join("prints-key");
    std::fs::write(&binary, "#!/bin/sh\nprintf '%s\\n' \"$TF_VAR_key\"\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    request.binary = binary.display().to_string();
    let read = sandcastle_core::providers::EnvSecret {
        secret: "demo-key".into(),
        value: "value-at-apply".into(),
        shell: Some("printf %s value-now".into()),
    };
    request.secrets.insert("TF_VAR_key".into(), read);
    tofu.apply(&request).await.unwrap();
    let apply = launcher.0.lock().unwrap()[1].clone();
    assert_eq!(apply.env["TF_VAR_key"], "value-at-apply");
    let run = |import: &str| {
        let ran = std::process::Command::new("sh")
            .args(["-c", import])
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (text(ran.stdout), ran.status.success(), text(ran.stderr))
    };
    let import = tofu.import_command(&request, &"c".repeat(64));
    assert!(!import.contains("value-at-apply"), "{import}");
    let set = "( TF_VAR_key=$(printf %s value-now) && export TF_VAR_key && ";
    assert!(import.starts_with(set), "{import}");
    let (out, ok, _) = run(&import);
    assert_eq!((out.as_str(), ok), ("value-now\nvalue-now\n", true));

    let gone = "echo 'the secret demo-key is gone' >&2; exit 1";
    request.secrets.get_mut("TF_VAR_key").unwrap().shell = Some(gone.into());
    let (out, ok, err) = run(&tofu.import_command(&request, &"c".repeat(64)));
    assert_eq!((out.as_str(), ok), ("", false));
    assert!(err.contains("the secret demo-key is gone"), "{err}");
}
