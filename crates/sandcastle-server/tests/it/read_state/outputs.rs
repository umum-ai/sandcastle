//! The runner gets one variable listing run-local files of
//! the listed states' outputs only, in the config's order, and nothing it
//! is given, nor anything the real runner composes, names a listed state.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use sandcastle_core::{
    process::{Cmd, Launcher, Output},
    providers::{ApplyRequest, IacRunner},
};
use serde_json::{Value, json};

use super::{DISTINCT, Shared, reading_harness, state};
use crate::common::{Applied, Harness};

/// A launcher that records each command and answers it with success.
#[derive(Default)]
pub struct Composed {
    pub cmds: Mutex<Vec<Cmd>>,
}

#[async_trait]
impl Launcher for Composed {
    async fn run_stoppable(
        &self,
        cmd: &Cmd,
        stop: sandcastle_core::process::StopAt<'_>,
    ) -> anyhow::Result<Output> {
        stop.check()?;
        self.run(cmd).await
    }

    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.cmds.lock().unwrap().push(cmd.clone());
        let stdout = r#"{"sandcastle":{"value":{"urls":{},"migrate":[],"probes":[]}}}"#;
        Ok(Output {
            code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        })
    }

    async fn spawn(&self, cmd: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        anyhow::bail!("nothing spawns here: {cmd:?}")
    }
}

/// The commands the real local runner composes for an apply and a destroy
/// of `request` on the harness's state directory: each must name the
/// staging's own state only and give the run-local files in
/// `TF_VAR_read_state`, never a source of `sources`.
pub async fn composed_names_only_own_state(h: &Harness, request: &ApplyRequest, sources: &[&str]) {
    let launcher = Arc::new(Composed::default());
    let tofu = sandcastle_iac::Tofu {
        clock: h.clock.clone(),
        launcher: launcher.clone(),
        state_dir: h.iac.state_dir.clone(),
        plugin_cache: h.data.path().join("plugins"),
        settings: "settings.yaml".into(),
        left_locks: None,
    };
    tofu.apply(request).await.ok();
    tofu.destroy(request).await.ok();
    let cmds = launcher.cmds.lock().unwrap().clone();
    assert_ne!(cmds.len(), 0);
    let own = h
        .iac
        .state_dir
        .join(format!("{}.tfstate", request.inputs.name));
    let paths: Vec<_> = request
        .read_state
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    for cmd in &cmds {
        let words = format!("{:?} {:?}", cmd.args, cmd.env);
        for source in sources {
            assert!(!words.contains(source), "{source} in {words}");
        }
        for state in cmd.args.iter().filter_map(|a| a.strip_prefix("-state=")) {
            assert_eq!(state, own.display().to_string());
        }
        if !paths.is_empty() {
            let given = cmd.env.get("TF_VAR_read_state").expect("the variable");
            assert_eq!(serde_json::from_str::<Vec<String>>(given).unwrap(), paths);
        }
    }
}

/// The outputs of the state file `bytes`.
fn outputs(bytes: &[u8]) -> Value {
    serde_json::from_slice::<Value>(bytes).unwrap()["outputs"].clone()
}

/// Asserts that the run `applied` got, for each of `sources` in order, a
/// file of its run's directory holding the source's outputs now, as the
/// source has them, and no resource.
pub fn read_now(h: &Harness, applied: &Applied, sources: &[&str]) {
    let request = &applied.request;
    assert_eq!(request.read_state.len(), sources.len(), "{request:?}");
    for ((path, file), source) in request
        .read_state
        .iter()
        .zip(&applied.read_state)
        .zip(sources)
    {
        assert!(path.starts_with(h.work()), "{}", path.display());
        let file = file.as_ref().unwrap();
        let read: Value = serde_json::from_slice(file).unwrap();
        assert_eq!(read["version"], 4);
        assert_eq!(read["resources"], json!([]));
        assert_eq!(read["outputs"], outputs(&std::fs::read(source).unwrap()));
        assert!(!String::from_utf8_lossy(file).contains(DISTINCT));
    }
}

#[tokio::test]
async fn read_state_outputs() {
    let shared = Shared::new();
    let a_state = state(&[("greeting", json!("hello-a")), ("count", json!(3))], true);
    shared.write("a.tfstate", &a_state);
    shared.write("b.tfstate", &state(&[("region", json!("eu-b"))], false));
    let (a, b) = (shared.path("a.tfstate"), shared.path("b.tfstate"));
    let h = reading_harness(&[&b, &a]);
    h.ready("demo", json!({})).await;
    let applied = h.iac.applies.lock().unwrap().last().unwrap().clone();
    read_now(&h, &applied, &[&b, &a]);
    // a sensitive output stays sensitive
    let first: Value = serde_json::from_slice(applied.read_state[1].as_ref().unwrap()).unwrap();
    assert_eq!(first["outputs"]["greeting"]["sensitive"], json!(true));
    assert_eq!(first["outputs"]["count"]["value"], json!(3));
    let given = format!("{:?}", applied.request);
    assert!(!given.contains(&a) && !given.contains(&b), "{given}");
    composed_names_only_own_state(&h, &applied.request, &[&a, &b]).await;
}
