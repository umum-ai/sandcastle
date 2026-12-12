//! The Builder on Cloud Build against the double: the create request field
//! by field, the digest and the log link a build answers, its context gone
//! whatever the end, `find` by the attempt's tag, and polling that moves only
//! with the injected clock.

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use sandcastle_core::{
    clock::ManualClock,
    config::Output,
    ops::POLL,
    process::ToolFailed,
    providers::{Attempt, BuildLog, BuildRequest, Builder},
};
use sandcastle_gcp::{
    build::CloudBuild, credentials::Credentials, double::Google, storage::GcsStore,
};
use serde_json::json;
use tokio::task::JoinHandle;

const PARENT: &str = "projects/p/locations/europe-west1";
const IMAGES: &str = "europe-west1-docker.pkg.dev/p/images";
const BUILDER: &str = "projects/p/serviceAccounts/builder@p.iam.gserviceaccount.com";

pub struct Stand {
    pub google: Arc<Google>,
    pub base: String,
    pub clock: Arc<ManualClock>,
    pub builder: Arc<CloudBuild>,
    dir: tempfile::TempDir,
}

pub async fn stand() -> Stand {
    stand_with(None).await
}

/// A stand whose builder names `token_secret` as the token secret.
pub async fn stand_with(token_secret: Option<&str>) -> Stand {
    let google = Arc::new(Google::default());
    let base = google.clone().serve().await;
    let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
    let credentials = Arc::new(Credentials::metadata(&base, clock.clone()));
    let builder = Arc::new(CloudBuild {
        image_builder: sandcastle_core::config::ImageBuilder::CloudBuild,
        github: base.clone(),
        registry: sandcastle_gcp::images::ArtifactImages {
            base: base.clone(),
            package: format!("{PARENT}/repositories/images/packages/build"),
            images: IMAGES.into(),
            credentials: credentials.clone(),
            clock: clock.clone(),
        },
        base: base.clone(),
        parent: PARENT.into(),
        builder: BUILDER.into(),
        source: Arc::new(GcsStore::new(&base, "source", credentials.clone())),
        source_bucket: "source".into(),
        instance: "sc".into(),
        assets: Arc::new(sandcastle_gcp::assets::ArtifactAssets {
            base: base.clone(),
            docker: sandcastle_gcp::Endpoints::all(&base).docker,
            images: IMAGES.into(),
            credentials: credentials.clone(),
            clock: clock.clone(),
            tokens: sandcastle_gcp::assets::Tokens::default(),
        }),
        secrets: Arc::new(sandcastle_gcp::secrets::SecretManager {
            base: base.clone(),
            project: "p".into(),
            granted: vec!["demo-key".into()],
            build_granted: vec!["demo-pkg".into()],
            credentials: credentials.clone(),
        }),
        iam: base.clone(),
        token_secret: token_secret.map(Into::into),
        credentials,
        clock: clock.clone(),
    });
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("ctx")).unwrap();
    std::fs::write(dir.path().join("ctx/Dockerfile"), "FROM scratch\n").unwrap();
    Stand {
        google,
        base,
        clock,
        builder,
        dir,
    }
}

impl Stand {
    pub fn request(&self, attempt: &str) -> BuildRequest {
        BuildRequest {
            context: self.dir.path().join("ctx"),
            dockerfile: "Dockerfile".into(),
            target: Some("app".into()),
            args: BTreeMap::from([("A".into(), "1".into())]),
            output: Output::Image,
            attempt: attempt.into(),
            inc: String::new(),
            destination: None,
            secrets: BTreeMap::new(),
        }
    }

    /// The build of `attempt` started, once it sleeps between two polls.
    async fn started(&self, attempt: &str) -> JoinHandle<anyhow::Result<(String, BuildLog)>> {
        let (builder, request) = (self.builder.clone(), self.request(attempt));
        let task = tokio::spawn(async move { builder.build(&request).await });
        self.clock.until_sleeping(1).await;
        task
    }

    /// The id of the build tagged `attempt`.
    pub fn id(&self, attempt: &str) -> String {
        let builds = self.google.build.builds();
        let build = builds.iter().find(|b| b["tags"] == json!([attempt]));
        build.unwrap()["id"].as_str().unwrap().into()
    }

    fn log_url(&self, attempt: &str) -> String {
        format!(
            "https://console.cloud.google.com/cloud-build/builds;region=europe-west1/{}?project=p",
            self.id(attempt)
        )
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_build_is_created_as_designed_and_answers_its_digest_and_log() {
    let s = stand().await;
    let (digest, log) = s.builder.build(&s.request("a1")).await.unwrap();
    let tag = format!("{IMAGES}/build:a1");
    assert_eq!(
        s.google.build.pushed(),
        BTreeMap::from([(tag.clone(), digest.clone())])
    );
    // pushed into Artifact Registry: the tag and its version
    assert_eq!(s.google.artifacts.tags(), s.google.build.pushed());
    assert_eq!(
        s.google.artifacts.versions(),
        [format!("{IMAGES}/build@{digest}")]
    );
    assert!(digest.starts_with("sha256:"), "{digest}");
    assert_eq!(log, BuildLog::Link(s.log_url("a1")));
    let build = &s.google.build.builds()[0];
    let source = &build["source"]["storageSource"];
    assert_eq!(source["bucket"], "source");
    assert_eq!(source["object"], "contexts/a1.tgz");
    assert!(
        source["generation"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .is_ok()
    );
    let step = json!({
        "name": "gcr.io/cloud-builders/docker",
        "env": ["DOCKER_BUILDKIT=1"],
        "args": ["build", "--platform", "linux/amd64", "-f", "Dockerfile", "--target", "app",
            "--build-arg", "A=1", "--label", "sandcastle-instance=sc", "-t", tag, "."],
        // set by Cloud Build at the build's end
        "status": "SUCCESS",
    });
    assert_eq!(build["steps"], json!([step]));
    assert_eq!(build["images"], json!([tag]));
    assert_eq!(build["serviceAccount"], BUILDER);
    assert_eq!(build["options"], json!({"logging": "CLOUD_LOGGING_ONLY"}));
    assert_eq!(build["tags"], json!(["a1"]));
    assert!(s.google.names("source").is_empty(), "the context stays");
    assert_eq!(s.builder.tag("a1"), tag);
    assert_eq!(
        s.builder.reference("sha256:d"),
        format!("{IMAGES}/build@sha256:d")
    );
    assert_eq!(
        s.builder.version().await.unwrap(),
        "cloud-build docker linux/amd64 1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn polling_moves_only_with_the_clock() {
    let s = stand().await;
    s.google.build.hold_builds();
    let task = s.started("a1").await;
    s.google.build.finish(&s.id("a1"), "SUCCESS");
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(!task.is_finished(), "polled without the clock");
    assert_eq!(s.google.names("source"), ["contexts/a1.tgz"]);
    s.clock.advance(POLL);
    let (digest, _) = task.await.unwrap().unwrap();
    assert_eq!(s.google.build.pushed()[&s.builder.tag("a1")], digest);
    assert_eq!(s.google.names("source"), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_build_fails_naming_its_status_and_leaves_no_context() {
    let s = stand().await;
    s.google.build.hold_builds();
    let task = s.started("a1").await;
    s.google.build.finish(&s.id("a1"), "FAILURE");
    s.clock.advance(POLL);
    let error = task.await.unwrap().unwrap_err();
    let failed = error.downcast_ref::<ToolFailed>().unwrap();
    assert!(failed.message.contains("FAILURE"), "{}", failed.message);
    assert!(
        failed.output.contains("Build step failure"),
        "{}",
        failed.output
    );
    assert!(
        failed.output.contains(&s.log_url("a1")),
        "{}",
        failed.output
    );
    assert!(s.google.names("source").is_empty(), "the context stays");
    assert!(s.google.build.pushed().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn find_tells_an_attempt_absent_running_finished_or_failed() {
    let s = stand().await;
    // none: the empty list is asked once more, after a poll on the clock
    let find = {
        let builder = s.builder.clone();
        tokio::spawn(async move { builder.find("a0").await })
    };
    s.clock.until_sleeping(1).await;
    s.clock.advance(POLL);
    assert_eq!(find.await.unwrap().unwrap(), Attempt::Absent);

    s.google.build.hold_builds();
    let built = s.started("a1").await;
    assert_eq!(s.builder.find("a1").await.unwrap(), Attempt::Running);
    s.google.build.finish(&s.id("a1"), "SUCCESS");
    let digest = s.google.build.pushed()[&s.builder.tag("a1")].clone();
    let log = Some(BuildLog::Link(s.log_url("a1")));
    assert_eq!(
        s.builder.find("a1").await.unwrap(),
        Attempt::Finished { digest, log }
    );
    assert!(
        s.google.names("source").is_empty(),
        "a finished attempt's context stays"
    );
    s.clock.advance(POLL);
    built.await.unwrap().unwrap();

    let failed = s.started("a2").await;
    s.google.build.finish(&s.id("a2"), "FAILURE");
    assert_eq!(s.builder.find("a2").await.unwrap(), Attempt::Absent);
    s.clock.advance(POLL);
    failed.await.unwrap().unwrap_err();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_double_refuses_a_build_without_logs_or_its_source() {
    let s = stand().await;
    s.google.accept("t");
    let generation = s.google.put("source", "ctx.tgz", b"tar", None).unwrap();
    let url = format!("{}/v1/{PARENT}/builds", s.base);
    let create = |body: serde_json::Value| {
        let request = reqwest::Client::new().post(&url).bearer_auth("t");
        let request = request.header("Content-Type", "application/json");
        request.body(body.to_string()).send()
    };
    let source = |object: &str, generation: u64| {
        let source =
            json!({"bucket": "source", "object": object, "generation": generation.to_string()});
        json!({"storageSource": source})
    };
    let body = json!({"source": source("ctx.tgz", generation), "serviceAccount": BUILDER});
    let answer = create(body).await.unwrap();
    assert_eq!(answer.status(), 400);
    assert!(answer.text().await.unwrap().contains("logs_bucket"));
    let options = json!({"logging": "CLOUD_LOGGING_ONLY"});
    for (object, generation) in [("ctx.tgz", generation + 1), ("other.tgz", generation)] {
        let body = json!({"source": source(object, generation), "serviceAccount": BUILDER, "options": options});
        assert_eq!(
            create(body).await.unwrap().status(),
            400,
            "{object} {generation}"
        );
    }
    let body = json!({"source": source("ctx.tgz", generation), "serviceAccount": BUILDER, "options": options});
    assert_eq!(create(body).await.unwrap().status(), 200);
    assert_eq!(s.google.build.builds().len(), 1);
}
