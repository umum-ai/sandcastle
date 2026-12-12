//! Each stand's default example config, as its start writes it, judged
//! against the settings that start writes as the instance judges a pending
//! config at `approve-config`: its offline problems
//! (`sandcastle_core::control::problems`) and its reach
//! (`sandcastle_core::control::reach`) in the instance's secrets and shared
//! states, on the local adapter's own (`EnvFile`, `LocalStates`) and on the
//! `gcp` adapter's (`SecretManager`, `GcsStates`) over the Google double.

use std::{os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};

use sandcastle_core::{
    clock::ManualClock,
    config::{Config, Settings},
    control::{Reached, problems, reach},
};
use sandcastle_gcp::{
    credentials::Credentials, double::Google, read_state::GcsStates, secrets::SecretManager,
};
use sandcastle_local::{env_file::EnvFile, read_state::LocalStates};

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up, output, read};
use crate::handler::SharedState;
use crate::stand;

/// The problems of the config `text` against the secrets and shared states
/// `reached`, as `approve-config` finds them.
async fn judged(text: &str, reached: Reached<'_>) -> Vec<String> {
    let mut found = problems(text.as_bytes());
    let config = Config::from_yaml(text).unwrap();
    assert!(!config.read_state.is_empty(), "{text}");
    found.extend(reach(reached, &config).await);
    found
}

/// The local stand: what a fresh start writes before serve starts (the env
/// secrets, the shared state, the control repository, settings.yaml); its
/// config `main` has no problem, and the judgement is no formality: the
/// shared state made writable is one.
#[tokio::test]
async fn stand_configs_reach_local() {
    let shared = SharedState::new();
    let settings = stand::lib_in(
        shared.state(),
        "demo_secret && env_secret \"$PKG_TOKEN\" && control_repo host http://host:4250/package.txt \
         && stack_settings 4242 http://gh reg:5000",
    );
    let settings = Settings::from_yaml(&settings).unwrap();
    assert!(settings.builder.buildx.is_some());
    let local = settings.cloud.local.clone().unwrap();
    let stack = shared.state().join("sandcastle/stacks/epic-a");
    let text = read(stack.join("control/demo/control/main/sandcastle.yaml"));
    let data = local.data.clone();
    let secrets = EnvFile {
        path: local.env_file.clone().unwrap().into(),
    };
    let states = LocalStates {
        listed: local.read_state.clone(),
        data: data.clone().into(),
        state_dir: Path::new(&data).join("state"),
    };
    assert_eq!(
        local.read_state,
        [shared.file().display().to_string()],
        "{settings:?}"
    );
    let reached = Reached {
        secrets: &secrets,
        states: &states,
    };
    assert_eq!(judged(&text, reached).await, Vec::<String>::new());

    let dir = shared.file().parent().unwrap().to_owned();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let found = judged(&text, reached).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("its directory"), "{found:?}");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
}

/// The Google Cloud stand: the config gcp-up uploads as the control
/// repository's `main`, against the settings its bootstrap gets (the
/// variables gcp-up writes: `env_secrets`, `read_state`; the buckets its
/// outputs name), with what gcp-up wrote to the project (the env secret's
/// version, the shared state's object) on the Google double.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_configs_reach_gcp() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let dir = shims.stand("fixmate-r0", A);
    let vars: serde_json::Value =
        serde_json::from_str(&read(dir.join("stand.tfvars.json"))).unwrap();
    assert_eq!(vars["gcp_cloud_build"], serde_json::json!({}));
    let strings = |key: &str| -> Vec<String> {
        let list = vars[key].as_array().map(Vec::as_slice).unwrap_or_default();
        list.iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    let (granted, listed) = (strings("env_secrets"), strings("read_state"));
    assert_eq!(listed.len(), 1, "{vars}");

    let google = Arc::new(Google::default());
    google.accept("ya29.t");
    let base = google.clone().serve().await;
    let value = read(dir.join("secrets/demo-secret"));
    for secret in &granted {
        google.secrets.add("fixmate-r0", secret, &value);
    }
    let objects = shims.dir.path().join("objects");
    let source = listed[0].clone();
    let (bucket, prefix) = source["gs://".len()..].split_once('/').unwrap();
    let object = format!("{prefix}/default.tfstate");
    let bytes = std::fs::read(objects.join(bucket).join(&object)).unwrap();
    google.put(bucket, &object, &bytes, None);

    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Arc::new(Credentials::fixed("ya29.t", clock.clone()));
    let secrets = SecretManager {
        base: base.clone(),
        project: "fixmate-r0".into(),
        granted,
        build_granted: strings("build_secrets"),
        credentials: credentials.clone(),
    };
    let states = GcsStates {
        base,
        listed,
        state_bucket: output("state_bucket").into(),
        written: vec![
            output("store_bucket").into(),
            output("source_bucket").into(),
        ],
        credentials,
        check: true,
        clock,
    };
    let reached = Reached {
        secrets: &secrets,
        states: &states,
    };
    let text = shims.submitted(A);
    assert_eq!(judged(&text, reached).await, Vec::<String>::new());

    // no formality: the object gone is a problem
    google.remove(bucket, &object);
    let found = judged(&text, reached).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ends_with("does not exist"), "{found:?}");
}
