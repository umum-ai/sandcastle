//! Real composition, server, core and transport clients. Only GitHub,
//! Google, Docker and the infrastructure tool are doubles.
mod recovery;
mod workflow;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle::{
    builders::{Connections, Google},
    gcp, serve,
};
use sandcastle_core::{
    config::{
        Settings,
        builder::{Builders, Buildx},
    },
    faults::Faults,
    process::{Cmd, Launcher, Output},
    providers::NoSecrets,
    staging::Status,
};
use sandcastle_gcp::{Endpoints, credentials::Credentials, double};
use sandcastle_local::secrets::{GITHUB_APP_ID, GITHUB_APP_KEY};
use serde_json::{Value, json};

use crate::{
    common::{self, APP_KEY, FakeDocker, Harness, SETTINGS},
    gcp_world::{
        CONFIG, Stand,
        walk::{destroyed, pass, ready},
        world::write_secret,
    },
};
use workflow::{Workflow, actions, reference};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn omitted_builder_requires_actions_access_on_either_host() {
    let stand = Stand::new(CONFIG).await;
    let mut settings = stand.settings.clone();
    let dir = stand.dir.path();
    write_secret(dir, GITHUB_APP_ID, "4242");
    write_secret(dir, GITHUB_APP_KEY, &APP_KEY.0);
    let path = dir.join("settings.yaml");
    for (extra, expected) in [
        ("", "builder.github_actions"),
        ("builder: {unknown: {}}", "unknown"),
        ("builder: {provider: buildx}", "provider"),
        ("builder: {buildx: {unexpected: 1}}", "unexpected"),
        (
            "builder: {gcp_cloud_build: {project: builds-project}}",
            "region",
        ),
    ] {
        let text = SETTINGS
            .replace("{instance}", "sc")
            .replace("/nonexistent", dir.to_str().unwrap());
        let text = format!("{text}\n{extra}\n");
        std::fs::write(&path, &text).unwrap();
        let error = serve::start(&path).err().expect("no fallback to Buildx");
        assert!(format!("{error:#}").contains(expected), "{error:#}");
        if extra.is_empty() {
            settings.builder = Settings::from_yaml(&text).unwrap().builder;
            let error = gcp::start(settings.clone(), &stand.world())
                .err()
                .expect("no fallback to Cloud Build");
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }
    settings.builder.buildx = Some(Buildx);
    assert!(
        gcp::start(settings, &stand.world())
            .err()
            .unwrap()
            .to_string()
            .contains("Docker")
    );
    assert_eq!(stand.google.build.builds(), [] as [Value; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn default_workflow_and_explicit_cloud_build_on_the_same_host() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = Arc::new(Workflow::default());
    let actions = actions(dir.path());
    let stand = Stand::with_workflow(CONFIG, workflow.router(), |settings| {
        *settings.builder = actions;
    })
    .await;
    let serve = stand.serve(Faults::default());
    let result = ready(&stand, &serve, "first", json!({})).await;
    let first = &result.builds["hello"];
    assert_eq!(first.reference.as_deref(), Some(reference().as_str()));
    assert_eq!(
        stand.tofu.applies.lock().unwrap()[0].images["hello"],
        reference()
    );
    assert_eq!(stand.google.build.builds(), [] as [Value; 0]);
    assert_eq!(workflow.inputs()[0]["sha"], result.composition["hello"].sha);
    assert!(first.link.ends_with("/actions/runs/42"));
    let again = ready(&stand, &serve, "first", json!({})).await;
    assert!(!again.builds["hello"].built);
    assert_eq!(workflow.inputs().len(), 1);
    destroyed(&stand, &serve, "first").await;
    pass(&stand).await;
    stand.removed().await.lines.unwrap();
    assert!(workflow.deleted());

    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let result = ready(&stand, &serve, "first", json!({})).await;
    let tag = stand.google.build.pushed().into_keys().next().unwrap();
    let image = format!(
        "{}@{}",
        tag.split(':').next().unwrap(),
        result.builds["hello"].digest
    );
    assert_eq!(stand.tofu.applies.lock().unwrap()[0].images["hello"], image);
}

struct Docker {
    host: Arc<FakeDocker>,
    calls: Mutex<Vec<Cmd>>,
}

#[async_trait]
impl Launcher for Docker {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.calls.lock().unwrap().push(cmd.clone());
        assert_eq!(cmd.program, Path::new("docker"));
        if cmd.args[0] == "pull" {
            assert_eq!(cmd.args[..3], ["pull", "--platform", "linux/amd64"]);
            self.host.load(&cmd.args[3], "built from pinned source");
        } else {
            assert_eq!(cmd.args[..2], ["image", "rm"]);
        }
        Ok(Output {
            code: Some(0),
            ..Output::default()
        })
    }
    async fn spawn(&self, _: &Cmd, _: &Path) -> anyhow::Result<String> {
        unreachable!()
    }
}

fn local() -> (Harness, Arc<Docker>, Connections) {
    let config = common::CONFIG.replace(
        "  web: {repo: demo/web, build: {dockerfile: Dockerfile}}\n",
        "",
    );
    let h = Harness::with_buildx("sc", &config);
    let docker = Arc::new(Docker {
        host: h.docker.clone(),
        calls: Mutex::default(),
    });
    let clients = Connections {
        instance: h.instance.clone(),
        clock: h.clock.clone(),
        assets: h.build_with.clone(),
        secrets: Arc::new(NoSecrets),
        delivery: Arc::new(sandcastle::builders::DockerPull(docker.clone())),
        buildx: Some(h.build_with.clone()),
        google: None,
        github_api: String::new(),
    };
    (h, docker, clients)
}

fn configure(h: &mut Harness, clients: &Connections, settings: &Builders) {
    h.build_with = clients.compose(settings).unwrap();
    h.restart();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cloud_build_delivers_to_docker_without_hosting_or_deployment_on_google() {
    let (mut h, docker, mut clients) = local();
    let google = Arc::new(double::Google::default());
    google.accept("test-token");
    clients.google = Some(Google {
        apis: Endpoints::all(&google.clone().serve().await),
        credentials: Arc::new(Credentials::fixed("test-token", h.clock.clone())),
    });
    let builder: Builders = serde_yaml::from_str(
        "gcp_cloud_build:
  project: producer
  region: us-east1
  images_repository: us-east1-docker.pkg.dev/producer/staging
  source_bucket: context-only
  builder_account: build@producer.iam.gserviceaccount.com",
    )
    .unwrap();
    configure(&mut h, &clients, &builder);
    let result = stage(&h, false).await;
    let image = format!(
        "us-east1-docker.pkg.dev/producer/staging/build@{}",
        result.builds["hello"].digest
    );
    assert_eq!(google.artifacts.versions(), std::slice::from_ref(&image));
    assert_eq!(docker.calls.lock().unwrap()[0].args[3], image);
    assert_eq!(
        h.iac.applies.lock().unwrap()[0].request.inputs.images["hello"],
        image
    );
    assert_eq!(google.run.executions(), [] as [double::run::Ran; 0]);
    stage(&h, true).await;
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(google.artifacts.versions(), [] as [String; 0]);
}

#[tokio::test]
async fn lost_dispatch_and_transient_poll_recover_on_docker_then_switch_and_clean() {
    let (mut h, docker, mut clients) = local();
    let workflow = Arc::new(Workflow::default());
    workflow.lose_response();
    clients.github_api = workflow.serve().await;
    let settings = actions(h.data.path());
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let result = h.driven(h.run("first", 1)).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(docker.calls.lock().unwrap()[0].args[3], reference());
    assert_eq!(
        h.iac.applies.lock().unwrap()[0].request.inputs.images["hello"],
        reference()
    );
    let previous = vec![settings];
    let buildx = Builders {
        buildx: Some(Buildx),
        previous,
        ..Builders::default()
    };
    configure(&mut h, &clients, &buildx);
    let next = stage(&h, false).await;
    assert!(next.builds["hello"].built);
    assert_ne!(next.builds["hello"].digest, result.builds["hello"].digest);
    assert_eq!(workflow.inputs().len(), 1);
    stage(&h, true).await;
    sandcastle_server::reconcile(&h.ops).await;
    assert!(workflow.deleted());
    assert_eq!(
        docker.calls.lock().unwrap().last().unwrap().args,
        ["image", "rm", &reference()]
    );
}

#[tokio::test]
async fn failed_workflow_with_published_tag_is_cleaned_and_never_applied() {
    let (mut h, docker, mut clients) = local();
    let workflow = Arc::new(Workflow::default());
    workflow.fail();
    clients.github_api = workflow.serve().await;
    let settings = actions(h.data.path());
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let result = h.run("first", 1).await;
    assert_eq!(result.status, Status::Failed);
    assert!(workflow.deleted());
    assert!(docker.calls.lock().unwrap().is_empty());
    assert!(h.iac.applies.lock().unwrap().is_empty());
}

async fn stage(h: &Harness, destroy: bool) -> sandcastle_core::staging::ResultBlock {
    let handle = if destroy {
        h.call("destroy_staging", json!({"name":"first"})).await
    } else {
        h.create("first", json!({})).await
    }
    .unwrap();
    let result = h.run("first", handle["seq"].as_u64().unwrap()).await;
    assert_eq!(
        result.status,
        if destroy {
            Status::Destroyed
        } else {
            Status::Ready
        },
        "{result:?}"
    );
    result
}

#[tokio::test]
async fn changing_the_default_after_publication_recovers_the_original_attempt() {
    let (mut h, _, mut clients) = local();
    let workflow = Arc::new(Workflow::default());
    clients.github_api = workflow.serve().await;
    let settings = actions(h.data.path());
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let stopped = h.faults.arm("after-image-publication");
    let id = h.executor.last("first");
    tokio::select! {
        reached = stopped => reached.unwrap(),
        finished = h.run("first",1) => panic!("{finished:?}"),
    }
    h.executor.kill(&id);
    let switched = Builders {
        buildx: Some(Buildx),
        previous: vec![settings],
        ..Builders::default()
    };
    configure(&mut h, &clients, &switched);
    sandcastle_server::reconcile(&h.ops).await;
    let result = h.run("first", 1).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    assert_eq!(h.buildx.builds(), [] as [Cmd; 0]);
    assert_eq!(workflow.inputs().len(), 1);
    assert_eq!(
        h.iac.applies.lock().unwrap()[0].request.inputs.images["hello"],
        reference()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn actions_images_and_cloud_build_assets_have_separate_keys_and_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = Arc::new(Workflow::default());
    let mut builders = actions(dir.path());
    builders
        .github_actions
        .as_mut()
        .unwrap()
        .build_secrets
        .push("npm-token".into());
    let config = crate::gcp_world::two_services()
        .replace(
            "dockerfile: Dockerfile}}",
            "dockerfile: Dockerfile, target: app, args: {SITE: '{name}'}, secrets: [npm]}}",
        )
        .replace("limits:", "build_secrets: {npm: npm-token}\nlimits:");
    let stand = Stand::with_workflow(&config, workflow.router(), |settings| {
        *settings.builder = builders;
    })
    .await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    ready(&stand, &serve, "mixed", json!({})).await;
    assert_eq!(stand.google.build.builds().len(), 1);
    assert!(stand.google.build.pushed().is_empty());
    let inputs = workflow.inputs();
    assert_eq!(inputs[0]["args"]["SITE"], "mixed");
    assert_eq!(inputs[0]["secrets"], json!({"npm":"npm-token"}));
    assert_eq!(inputs[0]["target"], "app");
    assert_eq!(
        stand.tofu.applies.lock().unwrap()[0].assets["site"],
        crate::gcp_world::assets::files()
    );
    assert_eq!(stand.holding("dispatch-only"), [] as [String; 0]);
    assert_eq!(stand.holding("package-only"), [] as [String; 0]);
    destroyed(&stand, &serve, "mixed").await;
    pass(&stand).await;
    stand.removed().await.lines.unwrap();
    assert!(workflow.deleted());
    assert_eq!(stand.google.artifacts.versions(), [] as [String; 0]);
}

#[test]
fn shipped_workflow_keeps_publication_separate_and_bootstrap_scopes_access() {
    use crate::bootstrap_gcp::{attr, blocks, local, nested, resource};
    let workflow: Value = serde_yaml::from_str(include_str!(
        "../../../../bootstrap/github/sandcastle-image.yml"
    ))
    .unwrap();
    assert_eq!(workflow["permissions"], json!({"packages":"write"}));
    assert_eq!(workflow["run-name"], "sandcastle-${{ inputs.attempt }}");
    let inputs = &workflow["on"]["workflow_dispatch"]["inputs"];
    assert_eq!(inputs.as_object().unwrap().len(), 2);
    for key in ["attempt", "spec"] {
        assert_eq!(inputs[key]["required"], true);
    }
    let steps = workflow["jobs"]["image"]["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    for step in steps {
        assert_eq!(step["shell"], "python");
        assert!(!step["run"].as_str().unwrap().contains("${{"));
    }
    assert!(
        steps[0]["run"]
            .as_str()
            .unwrap()
            .contains("tree.hexdigest()")
    );
    assert_eq!(
        steps[0]["env"]["SOURCE_TOKEN"],
        "${{ secrets.SANDCASTLE_SOURCE_READ }}"
    );
    assert!(!steps[1].to_string().contains("github.token"));
    assert_eq!(steps[2]["env"]["TOKEN"], "${{ github.token }}");
    let module = blocks();
    let grant = resource(
        &module,
        "google_secret_manager_secret_iam_member",
        "image_builder",
    );
    assert_eq!(
        attr(grant, "member"),
        "google_service_account.deployer.member"
    );
    assert_eq!(attr(grant, "for_each"), "local.action_credentials");
    let credentials = local(&module, "action_credentials").to_string();
    assert!(credentials.contains("var.github_actions != null"));
    let job = resource(&module, "google_cloud_run_v2_job", "converge");
    let template = nested(job, &["template", "template"]);
    let mounts = hcl::format::to_string(template).unwrap();
    assert!(mounts.contains("local.action_credentials"));
    assert!(!mounts.contains("github-app-key"));
}

#[tokio::test]
async fn one_key_selects_each_builder_including_previous_connections() {
    let (mut h, _, clients) = local();
    let explicit: Builders = serde_yaml::from_str("buildx: {}").unwrap();
    configure(&mut h, &clients, &explicit);
    stage(&h, false).await;
    assert_eq!(h.buildx.builds().len(), 1);

    let mut both = actions(h.data.path());
    both.buildx = Some(Buildx);
    let mut previous = explicit;
    previous.previous.push(both.clone());
    for config in [both, previous] {
        let error = clients.compose(&config).err().expect("ambiguous selection");
        assert!(error.to_string().contains("exactly one"), "{error}");
    }
}
