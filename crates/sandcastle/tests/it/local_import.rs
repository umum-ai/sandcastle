//! `import` (`sandcastle::local::import`) on the local adapter: the command
//! a container outside the state gets names the bundle and holds no value;
//! run after the env secrets changed, it gives the `IaC` binary their
//! current values in its environment alone, and with the env file gone it
//! fails naming the secret before any `IaC` command (PRD §10, §12).

use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle::local::{Local, import::Import};
use sandcastle_core::{
    binaries::Binaries,
    process::{Cmd, Launcher, Output},
    staging::{ADDRESS, Status},
};
use sandcastle_iac::Tofu;
use sandcastle_local::{
    env_file::EnvFile,
    secrets::{GITHUB_APP_ID, app_key},
};
use serde_json::json;

use crate::common::{CONFIG, FakeDocker, Harness, SETTINGS, SETTINGS_PATH};

const AT: &str = "docker_container.stray";

/// A launcher that records each command and succeeds.
#[derive(Default)]
pub struct Recorder(pub Mutex<Vec<Cmd>>);

#[async_trait]
impl Launcher for Recorder {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.0.lock().unwrap().push(cmd.clone());
        Ok(Output {
            code: Some(0),
            stdout: format!("{} ran\n", cmd.args[1]),
            stderr: String::new(),
        })
    }

    async fn spawn(&self, cmd: &Cmd, _: &Path) -> anyhow::Result<String> {
        anyhow::bail!("no command is spawned here: {cmd:?}")
    }
}

/// The value of `--<flag>` in the command line `line`.
pub fn flag(line: &str, flag: &str) -> String {
    let words: Vec<&str> = line.split_whitespace().collect();
    let at = words.iter().position(|w| *w == format!("--{flag}"));
    words[at.unwrap() + 1].to_owned()
}

/// Criteria 5 and 8 on the local adapter: two env secrets, one of a
/// hyphenated variable, rotated after the update that needs attention; the
/// import reads both again and gives them to `init` and `import` alone.
#[tokio::test]
async fn the_local_import_reads_the_bundles_secrets_again() {
    let mapping = "\nenv_secrets: {TF_VAR_key: demo-key, TF_VAR_api-key: api-key}\nrepos: [";
    let config = CONFIG.replacen("\nrepos: [", mapping, 1);
    let h = Harness::with_config("test", Arc::<FakeDocker>::default(), &config);
    h.write_env_file("demo-key=first\napi-key=one\n");
    h.create("demo", json!({})).await.unwrap();
    let ready = h.run("demo", 1).await;
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
    h.iac.state_rm("demo", "docker_container.web");
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", handle["seq"].as_u64().unwrap()).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let outside = &result.attention.as_ref().unwrap().resources[0];
    let command = &outside.import;
    assert!(
        command.starts_with(&format!("sandcastle import --settings {SETTINGS_PATH} ")),
        "{command}"
    );
    assert!(command.contains(&format!("'{ADDRESS}'")), "{command}");
    assert!(
        !command.contains("first") && !command.contains("one"),
        "{command}"
    );

    h.write_env_file("demo-key=second\napi-key=two\n");
    let launcher = Arc::new(Recorder::default());
    let import = Import {
        store: h.store.clone(),
        secrets: Arc::new(EnvFile { path: h.env_file() }),
        states: Arc::new(sandcastle_core::providers::NoSharedStates),
        registry: h.registry.clone(),
        builder: h.builder.clone(),
        binaries: Binaries {
            dir: h.data.path().join("iac"),
            source: h.settings.iac_releases.clone(),
            terraform_source: h.settings.terraform_releases.clone(),
            platform: "linux_amd64".into(),
            shipped: Some(h.shipped()),
            fetch: h.releases.clone(),
            clock: h.clock.clone(),
        },
        tofu: Tofu {
            launcher: launcher.clone(),
            state_dir: h.iac.state_dir.clone(),
            plugin_cache: h.data.path().join("plugins"),
            settings: SETTINGS_PATH.into(),
            left_locks: None,
        },
    };
    let (name, bundle) = (flag(command, "name"), flag(command, "bundle"));
    let clean = tempfile::tempdir().unwrap();
    let output = import
        .run(&name, &bundle, AT, &outside.id, clean.path())
        .await
        .unwrap();
    assert_eq!(output, "init ran\nimport ran\n");
    let ran = launcher.0.lock().unwrap().clone();
    let [init, imported] = ran.as_slice() else {
        panic!("{ran:?}")
    };
    for cmd in [init, imported] {
        assert_eq!(cmd.env["TF_VAR_key"], "second");
        assert_eq!(cmd.env["TF_VAR_api-key"], "two");
        assert!(
            !cmd.args
                .iter()
                .any(|a| a.contains("second") || a.contains("two")),
            "{cmd:?}"
        );
    }
    // the bundle materialised in a new workspace of the operator's directory
    let root = init.args[0].strip_prefix("-chdir=").unwrap();
    assert!(
        Path::new(root).starts_with(clean.path().join("import").join("stack")),
        "{root}"
    );
    assert!(Path::new(root).join("main.tf").is_file(), "{root}");
    assert_eq!(init.args[1], "init");
    assert_eq!(imported.args[1], "import");
    let tail = &imported.args[imported.args.len() - 2..];
    assert_eq!(tail, [AT, outside.id.as_str()]);

    // the env file gone: the import fails naming the secret, running nothing
    std::fs::remove_file(h.env_file()).unwrap();
    let failed = import
        .run(&name, &bundle, AT, &outside.id, clean.path())
        .await
        .unwrap_err();
    let failed = format!("{failed:#}");
    let named = "the env secret api-key of TF_VAR_api-key cannot be read: the secret api-key cannot be looked up";
    assert!(failed.starts_with(named), "{failed}");
    assert_eq!(launcher.0.lock().unwrap().len(), 2);
}

/// The import an operator runs from any directory reads the env file the
/// instance's executions read: a relative `cloud.local.env_file` lies beside
/// the settings file, never in the operator's working directory (the test's
/// own holds no `staging.env`).
#[tokio::test]
async fn the_import_reads_a_relative_env_file_beside_the_settings() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join(GITHUB_APP_ID), "4242\n").unwrap();
    let owner = std::fs::Permissions::from_mode(0o600);
    std::fs::set_permissions(data.join(GITHUB_APP_ID), owner).unwrap();
    app_key(&data).unwrap();
    let local = format!("data: {}, env_file: staging.env", data.display());
    let text = SETTINGS
        .replace("{instance}", "t")
        .replace("data: /nonexistent", &local);
    let settings = dir.path().join("settings.yaml");
    std::fs::write(&settings, text).unwrap();
    std::fs::write(dir.path().join("staging.env"), "demo-key=rotated\n").unwrap();
    assert!(!Path::new("staging.env").exists());

    let import = Local::load(&settings).unwrap().import(&settings).unwrap();
    assert_eq!(import.secrets.read("demo-key").await.unwrap(), "rotated");
}
