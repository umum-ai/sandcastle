//! The unit tests of the runner on the `gcs` backend: what it runs and
//! writes, recorded, the state bucket in memory.

use std::{collections::BTreeMap, sync::Mutex};

use sandcastle_core::{
    process::{Launcher, Output},
    providers::StackInputs,
    staging::ADDRESS,
    store::MemStore,
};
use serde_json::json;

use super::*;

/// Records each command with the backend file its `-chdir` held then, and
/// answers `output -json`, `state list` and the rest as tofu would.
#[derive(Default)]
struct Recorder(Mutex<Vec<(Cmd, Option<String>)>>);

impl Recorder {
    fn ran(&self) -> Vec<(Cmd, Option<String>)> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl Launcher for Recorder {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let dir = cmd.args[0].strip_prefix("-chdir=").map(PathBuf::from);
        let backend = dir.and_then(|d| {
            let file = [BACKEND_FILE, "backend.tf.json"].map(|f| d.join(f));
            file.iter().find_map(|f| std::fs::read_to_string(f).ok())
        });
        self.0.lock().unwrap().push((cmd.clone(), backend));
        let has = |word: &str| cmd.args.iter().any(|a| a == word);
        let stdout = if has("output") {
            json!({"sandcastle": {"sensitive": false, "type": "dynamic",
                "value": {"urls": {"hello": "https://hello-x.a.run.app"}}}})
            .to_string()
        } else if has("list") {
            "google_cloud_run_v2_service.hello\n".into()
        } else {
            "ran\n".into()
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

struct World {
    launcher: Arc<Recorder>,
    objects: Arc<MemStore>,
    runner: GcsTofu,
    request: ApplyRequest,
    _data: tempfile::TempDir,
}

fn world() -> World {
    let data = tempfile::tempdir().unwrap();
    let (launcher, objects) = (Arc::new(Recorder::default()), Arc::new(MemStore::bucket()));
    let runner = GcsTofu {
        tofu: Tofu {
            clock: Arc::new(sandcastle_core::clock::ManualClock::new(
                std::time::Duration::ZERO,
            )),
            launcher: launcher.clone(),
            state_dir: data.path().join("unused"),
            plugin_cache: data.path().join("plugins"),
            settings: "/secrets/settings/settings.yaml".into(),
            left_locks: None,
        },
        bucket: "epic-a-state".into(),
        objects: objects.clone(),
        scratch: data.path().join("work/state"),
    };
    let request = ApplyRequest {
        stop_at: None,
        binary: "/opt/tofu-a".into(),
        iac: "tofu".into(),
        work: data.path().join("work/demo/1/a1"),
        dir: data.path().join("work/demo/1/a1/stack"),
        inputs: StackInputs {
            name: "demo".into(),
            images: BTreeMap::from([("hello".into(), "images/build@sha256:ab".into())]),
            assets: BTreeMap::new(),
            refs: BTreeMap::from([("hello".into(), "3f9c".into())]),
        },
        env: BTreeMap::new(),
        secrets: BTreeMap::new(),
        read_state: Vec::new(),
        bundle: "b1".repeat(32),
    };
    World {
        launcher,
        objects,
        runner,
        request,
        _data: data,
    }
}

const BACKEND: &str =
    r#"{"terraform":{"backend":{"gcs":{"bucket":"epic-a-state","prefix":"demo"}}}}"#;

#[tokio::test]
async fn apply_and_destroy_run_on_the_backend_without_the_native_lock() {
    let w = world();
    let output = w.runner.apply(&w.request).await.unwrap();
    assert_eq!(output.value.urls["hello"], "https://hello-x.a.run.app");
    w.runner.destroy(&w.request).await.unwrap();
    let chdir = format!("-chdir={}", w.request.dir.display());
    let vars = [
        "-var",
        "name=demo",
        "-var",
        r#"images={"hello":"images/build@sha256:ab"}"#,
        "-var",
        "assets={}",
        "-var",
        r#"refs={"hello":"3f9c"}"#,
    ];
    let init = ["init", "-input=false", "-no-color", "-lock=false"];
    let verb = |v: &str| {
        let head = [
            v,
            "-auto-approve",
            "-input=false",
            "-no-color",
            "-lock=false",
        ];
        std::iter::once(chdir.as_str())
            .chain(head)
            .chain(vars)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let with_chdir = |args: &[&str]| {
        std::iter::once(chdir.as_str())
            .chain(args.iter().copied())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let ran = w.launcher.ran();
    let args: Vec<_> = ran.iter().map(|(c, _)| c.args.clone()).collect();
    assert_eq!(
        args,
        [
            with_chdir(&init),
            verb("apply"),
            with_chdir(&["output", "-json", "-no-color"]),
            with_chdir(&init),
            verb("destroy"),
        ]
    );
    for (cmd, backend) in &ran {
        // the backend is there from the first init on
        assert_eq!(backend.as_deref(), Some(BACKEND));
        assert_eq!(cmd.program, PathBuf::from("/opt/tofu-a"));
        assert!(!cmd.args.iter().any(|a| a.starts_with("-state")), "{cmd:?}");
        assert_eq!(cmd.env["TF_IN_AUTOMATION"], "1");
    }
}

#[tokio::test]
async fn the_state_is_listed_through_the_backend_only_when_its_object_exists() {
    let w = world();
    let listed = w.runner.state("demo", "/opt/tofu-a", "tofu").await.unwrap();
    assert_eq!(listed, Vec::<String>::new());
    assert_eq!(w.launcher.ran().len(), 0);
    w.objects.put("demo/default.tfstate", b"{}", 0).unwrap();
    let listed = w.runner.state("demo", "/opt/tofu-a", "tofu").await.unwrap();
    assert_eq!(listed, ["google_cloud_run_v2_service.hello"]);
    let chdir = format!("-chdir={}", w.runner.scratch.join("demo").display());
    let ran = w.launcher.ran();
    let args: Vec<_> = ran.iter().map(|(c, _)| c.args.join(" ")).collect();
    assert_eq!(
        args,
        [
            format!("{chdir} init -input=false -no-color -lock=false"),
            format!("{chdir} state list -no-color"),
        ]
    );
    for (cmd, backend) in &ran {
        assert_eq!(backend.as_deref(), Some(BACKEND));
        assert_eq!(
            cmd.env["TF_PLUGIN_CACHE_DIR"],
            w.runner.tofu.plugin_cache.display().to_string()
        );
    }
}

#[tokio::test]
async fn removing_the_state_leaves_the_lock_record() {
    let w = world();
    w.runner.remove_state("demo").await.unwrap();
    w.objects.put("demo/default.tfstate", b"{}", 0).unwrap();
    w.objects.put("demo/sandcastle.lock", b"{}", 0).unwrap();
    w.objects.put("demo-2/default.tfstate", b"{}", 0).unwrap();
    w.runner.remove_state("demo").await.unwrap();
    let left: Vec<_> = w.objects.dump().into_keys().collect();
    assert_eq!(left, ["demo-2/default.tfstate", "demo/sandcastle.lock"]);
    assert_eq!(w.launcher.ran().len(), 0);
}

/// A state of format version 4 holding the service `held` in a child
/// module and the job `uid-3`; a data source of the service's type and a
/// resource of another type carry `stray` as their `uid`.
fn state(held: &str, stray: &str) -> String {
    let provider = "provider[\"registry.opentofu.org/hashicorp/google\"]";
    json!({
        "version": 4, "terraform_version": "1.13.11", "serial": 3,
        "lineage": "0d9c3f0e-0000-4000-8000-000000000000", "outputs": {},
        "resources": [
            {"module": "module.web", "mode": "managed", "type": "google_cloud_run_v2_service", "name": "hello", "provider": provider,
             "instances": [{"schema_version": 0, "attributes": {"uid": held, "name": "demo-hello"}}]},
            {"mode": "data", "type": "google_cloud_run_v2_service", "name": "seen", "provider": provider,
             "instances": [{"schema_version": 0, "attributes": {"uid": stray}}]},
            {"mode": "managed", "type": "google_cloud_run_v2_job", "name": "migrate", "provider": provider,
             "instances": [{"schema_version": 0, "attributes": {"uid": "uid-3"}}]},
            {"mode": "managed", "type": "google_storage_bucket", "name": "other", "provider": provider,
             "instances": [{"schema_version": 0, "attributes": {"uid": stray}}]}
        ]
    })
    .to_string()
}

#[tokio::test]
async fn a_labelled_service_or_job_is_outside_when_the_state_holds_none_managed_of_its_uid() {
    let w = world();
    let labelled_as = |kind: &str, n: &str, id: &str| Labelled {
        name: format!("projects/p/locations/europe-west1/{kind}/{n}"),
        id: id.into(),
        created: None,
        by_instance: true,
    };
    let service = |n: &str, id: &str| labelled_as("services", n, id);
    let labelled = [
        service("demo-hello", "uid-1"),
        service("demo-stray", "uid-2"),
        labelled_as("jobs", "demo-hello-migrate", "uid-3"),
    ];
    // no state: every one is outside
    let outside = w.runner.outside(&w.request, &labelled).await.unwrap();
    assert_eq!(outside.len(), 3);
    let job = &outside[2];
    assert_eq!(
        job.delete.as_deref(),
        Some("gcloud run jobs delete demo-hello-migrate --region europe-west1 --project p")
    );
    assert!(
        job.import
            .ends_with(&format!("'{ADDRESS}' {}", labelled[2].name))
    );
    w.objects
        .put(
            "demo/default.tfstate",
            state("uid-1", "uid-2").as_bytes(),
            0,
        )
        .unwrap();
    let outside = w.runner.outside(&w.request, &labelled).await.unwrap();
    let [one] = outside.as_slice() else {
        panic!("{outside:?}")
    };
    assert_eq!(
        (one.name.as_str(), one.id.as_str()),
        (labelled[1].name.as_str(), "uid-2")
    );
    // standing alone: no execution's directory, the bundle by its digest
    let bundle = "b1".repeat(32);
    assert_eq!(
        one.import,
        format!(
            "sandcastle import --settings /secrets/settings/settings.yaml --name demo --bundle {bundle} '{ADDRESS}' {}",
            labelled[1].name
        )
    );
    assert_eq!(
        one.delete.as_deref(),
        Some("gcloud run services delete demo-stray --region europe-west1 --project p")
    );
    // nothing ran, nothing was written
    assert_eq!(w.launcher.ran().len(), 0);
    assert!(!w.request.dir.exists());
    // a state the runner cannot read is an error naming it
    let generation = w
        .objects
        .get("demo/default.tfstate")
        .unwrap()
        .unwrap()
        .generation;
    w.objects
        .put("demo/default.tfstate", b"nope", generation)
        .unwrap();
    let e = w.runner.outside(&w.request, &labelled).await.unwrap_err();
    assert!(format!("{e:#}").contains("demo/default.tfstate"), "{e:#}");
}
