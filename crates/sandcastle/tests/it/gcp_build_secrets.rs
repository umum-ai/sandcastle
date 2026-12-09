//! The config's `build_secrets` on `gcp` settings (PRD §9.3, §12): a
//! service's build fetches each source with a step of its own, as the
//! builder, into a volume local to the build, and its `docker build` step
//! mounts each id from there; Sandcastle judges each source from its
//! metadata before the build and never reads a value; a value changed alone
//! reuses the build; a fetch that fails, a refused mint or a source lost
//! since the approval fails `build` naming it.

use sandcastle_core::{
    faults::Faults,
    staging::{ResultBlock, Status},
};
use serde_json::{Value, json};

use crate::gcp_world::{
    CONFIG, PROJECT, Serve, Stand,
    assets::SITE,
    secrets::built_with,
    walk::{approve, create, events, get, ready},
};

const NAME: &str = "first";
/// The value of `demo-pkg` in Secret Manager.
const VALUE: &str = "pkg-t0ken-kept-nowhere";
/// The value of `demo-npm`.
const OTHER: &str = "npm-t0ken-kept-nowhere";
const BUILDER: &str = "projects/p/serviceAccounts/b@p.iam.gserviceaccount.com";

/// The create (an update) of `name` with `overrides`, approved when it
/// waits for it: the result its execution ended with.
pub async fn to_end(stand: &Stand, serve: &Serve, overrides: Value) -> ResultBlock {
    let result = create(stand, serve, NAME, overrides).await;
    match result.approval.clone() {
        Some(approval) if result.status == Status::AwaitingApproval => {
            approve(stand, serve, &approval.id).await.1
        }
        _ => result,
    }
}

/// The fetch step of `source` from the secret `secret` at `version`.
pub fn fetch(source: &str, secret: &str, version: &str) -> Value {
    json!({
        "id": format!("sandcastle-fetch-{source}"),
        "name": "gcr.io/cloud-builders/gcloud",
        "entrypoint": "gcloud",
        "args": ["secrets", "versions", "access", version, format!("--secret={secret}"),
                 format!("--project={PROJECT}"), format!("--out-file=/sandcastle-secrets/{source}")],
        "volumes": [{"name": "sandcastle-secrets", "path": "/sandcastle-secrets"}],
        "status": "SUCCESS",
    })
}

/// The `--secret` arguments of `step`.
pub fn mounts(step: &Value) -> Vec<String> {
    let args = step["args"].as_array().unwrap();
    let after = args.windows(2).filter(|w| w[0] == "--secret");
    after.map(|w| w[1].as_str().unwrap().to_owned()).collect()
}

/// Nothing Sandcastle sends Cloud Build, answers of `NAME`'s seqs up to
/// `seq` or keeps in the Store holds `value`.
pub async fn kept_nowhere(stand: &Stand, serve: &Serve, value: &str, seq: u64) {
    for build in stand.google.build.builds() {
        assert!(!build.to_string().contains(value), "{build:#}");
    }
    let shown = get(serve, NAME).await.to_string();
    assert!(!shown.contains(value), "{shown}");
    for seq in 1..=seq {
        let said = Value::from(events(serve, NAME, seq).await).to_string();
        assert!(!said.contains(value), "{said}");
    }
    assert_eq!(stand.holding(value), [] as [String; 0]);
}

/// Criterion 2: `hello` names `pkg_token` and `pkg_again`, both of the
/// source `demo-pkg`: its build gets one fetch step keyed by the source,
/// running as the builder (the build's identity), reading `latest` into
/// the build's volume; the docker step shares the volume and mounts both
/// ids from that file. The request holds names and steps, no value; no
/// record, event or answer does; Sandcastle read only metadata.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_secrets_gcp_fetch_as_the_builder() {
    let mapping = "pkg_token: demo-pkg, pkg_again: demo-pkg";
    let config = built_with(CONFIG, "hello", "pkg_token, pkg_again", mapping);
    let stand = Stand::new(&config).await;
    stand.google.secrets.add(PROJECT, "demo-pkg", VALUE);
    let serve = stand.serve(Faults::default());
    let result = ready(&stand, &serve, NAME, json!({})).await;
    let [build] = stand.google.build.builds().try_into().unwrap();
    assert_eq!(build["serviceAccount"], BUILDER);
    let steps = build["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 2, "{build:#}");
    assert_eq!(steps[0], fetch("demo-pkg", "demo-pkg", "latest"));
    assert_eq!(steps[1]["name"], "gcr.io/cloud-builders/docker");
    assert_eq!(steps[1]["volumes"], steps[0]["volumes"]);
    assert_eq!(
        mounts(&steps[1]),
        [
            "id=pkg_again,src=/sandcastle-secrets/demo-pkg",
            "id=pkg_token,src=/sandcastle-secrets/demo-pkg"
        ]
    );
    // the context stays its last argument
    assert_eq!(steps[1]["args"].as_array().unwrap().last().unwrap(), ".");
    kept_nowhere(&stand, &serve, VALUE, result.seq).await;
    let calls = stand.google.secrets.calls();
    assert!(calls.iter().all(|c| !c.access), "{calls:?}");
    assert!(calls.iter().any(|c| c.secret == "demo-pkg"), "{calls:?}");
}

/// The asset build of `site` gets the same fetch step and mount before its
/// publishing step.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_secrets_gcp_mount_the_asset_build() {
    let config = built_with(SITE, "site", "pkg_token", "pkg_token: demo-pkg");
    let stand = Stand::new(&config).await;
    stand.google.secrets.add(PROJECT, "demo-pkg", VALUE);
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let result = ready(&stand, &serve, NAME, json!({})).await;
    let [build] = stand.google.build.builds().try_into().unwrap();
    let steps = build["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 3, "{build:#}");
    assert_eq!(steps[0], fetch("demo-pkg", "demo-pkg", "latest"));
    assert_eq!(
        mounts(&steps[1]),
        ["id=pkg_token,src=/sandcastle-secrets/demo-pkg"]
    );
    assert_eq!(steps[1]["volumes"], steps[0]["volumes"]);
    assert_eq!(steps[2]["id"], "sandcastle-publish-assets");
    kept_nowhere(&stand, &serve, VALUE, result.seq).await;
}

/// Criterion 4: when only a secret's value changes, an update of the same
/// staging hits the build index: no new build, no new mint.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_secrets_reuse_gcp_when_only_a_value_changes() {
    let mapping = "pkg_token: demo-pkg, access: builder-access-token";
    let config = built_with(CONFIG, "hello", "pkg_token, access", mapping);
    let stand = Stand::new(&config).await;
    stand.google.secrets.add(PROJECT, "demo-pkg", "one");
    let serve = stand.serve(Faults::default());
    let created = ready(&stand, &serve, NAME, json!({})).await;
    assert_eq!(stand.google.build.builds().len(), 1);
    assert_eq!(stand.google.iam.mints().len(), 1);
    stand.google.secrets.add(PROJECT, "demo-pkg", "two");
    let updated = ready(&stand, &serve, NAME, json!({})).await;
    assert_eq!(stand.google.build.builds().len(), 1, "nothing submitted");
    assert_eq!(stand.google.iam.mints().len(), 1, "nothing minted");
    let hello = &updated.builds["hello"];
    assert!(!hello.built, "{hello:?}");
    assert_eq!(hello.digest, created.builds["hello"].digest);
}

/// A run's end: `failed` at `build`, its message naming `needle` and
/// holding no value.
fn failed_naming(result: &ResultBlock, needle: &str) -> String {
    assert_eq!(result.status, Status::Failed, "{result:?}");
    let error = result.error.clone().unwrap();
    assert_eq!(error.step, "build", "{error:?}");
    assert!(error.message.contains(needle), "{}", error.message);
    let shown = format!("{error:?}");
    for value in [VALUE, OTHER, "ya29.minted"] {
        assert!(!shown.contains(value), "{shown}");
    }
    error.message
}

/// Criterion 6: with two build secrets and `builder-access-token`
/// approved, each source passing every metadata check: the second's fetch
/// step ending `FAILURE` fails `build` naming that source; a refused mint
/// fails it naming `builder-access-token`, with no build submitted; a
/// source deleted, or disabled, since fails it at the pre-flight naming
/// that source, no build submitted and nothing minted. No message holds a
/// value or a token, and every token version is destroyed.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn build_secrets_failures_gcp_name_the_source() {
    let mapping = "pkg_token: demo-pkg, npm_token: demo-npm, access: builder-access-token";
    let ids = "pkg_token, npm_token, access";
    let stand = Stand::new(&built_with(CONFIG, "hello", ids, mapping)).await;
    let secrets = &stand.google.secrets;
    secrets.add(PROJECT, "demo-pkg", VALUE);
    secrets.add(PROJECT, "demo-npm", OTHER);
    let serve = stand.serve(Faults::default());

    stand.google.build.fail_step("sandcastle-fetch-demo-npm");
    let failed = to_end(&stand, &serve, json!({})).await;
    let message = failed_naming(&failed, "the build secret demo-npm could not be fetched");
    assert!(message.contains("ended FAILURE"), "{message}");
    let [build] = stand.google.build.builds().try_into().unwrap();
    // the token's fetch, demo-npm's, demo-pkg's, the docker step
    let steps = build["steps"].as_array().unwrap();
    let statuses: Vec<&Value> = steps.iter().map(|s| &s["status"]).collect();
    let (ok, failure) = (json!("SUCCESS"), json!("FAILURE"));
    assert_eq!(statuses, [&ok, &failure, &Value::Null, &Value::Null]);

    stand.google.iam.refuse(true);
    let failed = to_end(&stand, &serve, json!({"hello": "feature"})).await;
    let message = failed_naming(&failed, "builder-access-token");
    assert!(message.contains("403"), "{message}");
    assert_eq!(stand.google.build.builds().len(), 1, "nothing submitted");

    stand.google.iam.refuse(false);
    secrets.delete(PROJECT, "demo-npm");
    let failed = to_end(&stand, &serve, json!({"hello": "feature"})).await;
    failed_naming(
        &failed,
        "the build secret source demo-npm cannot be reached: the secret demo-npm does not exist",
    );
    secrets.add(PROJECT, "demo-npm", OTHER);
    secrets.disable(PROJECT, "demo-pkg");
    let failed = to_end(&stand, &serve, json!({"hello": "feature"})).await;
    failed_naming(
        &failed,
        "the latest version of the secret demo-pkg is DISABLED",
    );
    assert_eq!(stand.google.build.builds().len(), 1, "nothing submitted");
    assert_eq!(
        stand.google.iam.mints().len(),
        1,
        "minted for the first build alone"
    );
    let versions = secrets.versions(PROJECT, crate::gcp_world::secrets::TOKEN_SECRET);
    assert_eq!(versions, [("DESTROYED".into(), String::new())]);
    kept_nowhere(&stand, &serve, OTHER, failed.seq).await;
}
