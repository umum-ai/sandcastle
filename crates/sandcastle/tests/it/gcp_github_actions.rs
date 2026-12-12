//! Real staging admission, convergence, reuse and removal with a workflow
//! dispatch and a registry push on the in-process doubles.

use std::sync::{Arc, Mutex};

use axum::{
    Json, Router,
    http::HeaderMap,
    routing::{get, post},
};
use sandcastle_core::faults::Faults;
use serde_json::{Value, json};

use crate::gcp_world::{
    IMAGES, PROJECT, SOURCE, Stand,
    secrets::{TOKEN_SECRET, built_with},
    two_services,
    walk::{destroyed, pass, ready},
};

const LOG: &str = "https://github.com/acme/images/actions/runs/41";
const TOKEN: &str = "dispatch-only";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn github_actions_by_default_builds_only_images_and_reuses_then_removes_the_digest() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let config = built_with(&two_services(), "hello", "pkg", "pkg: builder-access-token");
    let stand = Stand::configured(&config, |settings, google, fake| {
        settings.github.url = format!("http://{}", listener.local_addr().unwrap());
        settings.cloud.gcp.as_mut().unwrap().image_builder = serde_json::from_value(json!({
            "repo":"acme/images","branch":"main","token_secret":"dispatch"
        }))
        .unwrap();
        google.secrets.add(PROJECT, "dispatch", TOKEN);
        let google = google.clone();
        let seen = calls.clone();
        let runs = calls.clone();
        let dispatch = move |headers: HeaderMap, Json(body): Json<Value>| async move {
            assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
            assert_eq!(headers["x-github-api-version"], "2026-03-10");
            assert_eq!(body["ref"], "main");
            let inputs = &body["inputs"];
            let attempt = inputs["attempt"].as_str().unwrap();
            let (generation, bytes) = google
                .object(SOURCE, &format!("contexts/{attempt}.json"))
                .unwrap();
            assert_eq!(
                inputs,
                &json!({"attempt":attempt,"generation":generation.to_string()})
            );
            let spec: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(spec["dockerfile"], "Dockerfile");
            assert_eq!(
                spec["secrets"]["pkg"],
                json!({"name":TOKEN_SECRET,"version":"1"})
            );
            let (source, _) = google
                .object(SOURCE, &format!("contexts/{attempt}.tgz"))
                .unwrap();
            assert_eq!(spec["generation"], source.to_string());
            let tag = format!("{IMAGES}/build:{attempt}");
            assert_eq!(spec["tag"], tag);
            google
                .artifacts
                .push(&tag, &format!("sha256:{}", "a".repeat(64)));
            seen.lock().unwrap().push(attempt.to_owned());
            Json(json!({"workflow_run_id":41,"html_url":LOG}))
        };
        let run = move || async move {
            let attempt = runs.lock().unwrap()[0].clone();
            Json(
                json!({"id":41, "display_title":format!("sandcastle-{attempt}"),
                "status":"completed","conclusion":"success","html_url":LOG}),
            )
        };
        let app = Router::new()
            .route(
                "/repos/acme/images/actions/workflows/sandcastle.yml/dispatches",
                post(dispatch),
            )
            .route("/repos/acme/images/actions/runs/41", get(run))
            .fallback_service(fake.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
    })
    .await;
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let first = ready(&stand, &serve, "first", json!({})).await;
    let digest = format!("sha256:{}", "a".repeat(64));
    assert_eq!(first.builds["hello"].digest, digest);
    assert_eq!(first.builds["hello"].link, LOG);
    assert_eq!(
        stand.tofu.applies.lock().unwrap()[0].images["hello"],
        format!("{IMAGES}/build@{digest}")
    );
    let next = ready(&stand, &serve, "first", json!({})).await;
    assert!(!next.builds["hello"].built);
    assert_eq!(next.builds["hello"].link, LOG);
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(stand.google.build.builds().len(), 1);
    assert_eq!(stand.google.names(SOURCE), Vec::<String>::new());
    assert_eq!(
        stand.google.secrets.versions(PROJECT, TOKEN_SECRET)[0].0,
        "DESTROYED"
    );
    assert_eq!(stand.holding(TOKEN), Vec::<String>::new());
    destroyed(&stand, &serve, "first").await;
    pass(&stand).await;
    stand.removed().await.lines.unwrap();
    assert_eq!(stand.google.artifacts.versions(), Vec::<String>::new());
}

#[test]
fn github_actions_requires_a_repository_and_an_isolated_credential() {
    use crate::gcp_world::settings;
    use sandcastle_core::config::{Actions, ImageBuilder};
    let mut settings = settings(std::path::Path::new("secrets"), "https://api.github.com");
    assert!(matches!(
        settings.gcp().unwrap().image_builder,
        ImageBuilder::CloudBuild
    ));
    settings.cloud.gcp.as_mut().unwrap().image_builder = ImageBuilder::default();
    assert!(matches!(
        settings.cloud.gcp.as_ref().unwrap().image_builder,
        ImageBuilder::GithubActions(_)
    ));
    assert!(
        settings
            .gcp()
            .unwrap_err()
            .to_string()
            .contains("github_actions")
    );
    for (repo, token) in [
        ("acme/images", "demo-key"),
        ("acme/images", "demo-pkg"),
        ("acme/images", TOKEN_SECRET),
        ("acme/../images", "dispatch"),
        ("acme/images", ""),
    ] {
        settings.cloud.gcp.as_mut().unwrap().image_builder = ImageBuilder::GithubActions(Actions {
            repo: repo.into(),
            branch: "main".into(),
            token_secret: token.into(),
        });
        assert!(settings.gcp().is_err(), "{repo} {token}");
    }
    for wrong in [
        json!({"kind":"missing"}),
        json!({"kind":"cloud_build","repo":"acme/images"}),
        json!({"kind":"github_actions","repo":"acme/images","branch":"main"}),
        json!({"kind":"github_actions","repo":"acme/images","branch":"main","token_secret":"dispatch","token":"raw"}),
    ] {
        assert!(serde_json::from_value::<ImageBuilder>(wrong).is_err());
    }
}

#[test]
fn github_actions_template_accepts_only_pinned_dispatch_inputs() {
    let workflow: Value =
        serde_yaml::from_str(include_str!("../../../../bootstrap/gcp/sandcastle.yml")).unwrap();
    let input = json!({"type":"string","required":true});
    assert_eq!(
        workflow["on"],
        json!({"workflow_dispatch":{"inputs":{
            "attempt":input,"generation":input
        }}})
    );
    assert_eq!(workflow["run-name"], "sandcastle-${{ inputs.attempt }}");
    assert_eq!(
        workflow["permissions"],
        json!({"contents":"read","id-token":"write"})
    );
    let steps = workflow["jobs"]["image"]["steps"].as_array().unwrap();
    let build = steps.last().unwrap();
    assert_eq!(build["env"]["ATTEMPT"], "${{ inputs.attempt }}");
    assert_eq!(build["env"]["GENERATION"], "${{ inputs.generation }}");
    let script = build["run"].as_str().unwrap();
    assert!(!script.contains("${{"));
    for option in [
        ".json#{generation}",
        ".tgz#{spec['generation']}",
        "linux/amd64",
        "--secret",
        "--target",
        "--build-arg",
        "--push",
    ] {
        assert!(script.contains(option), "{option}");
    }
}
