//! An interrupted deployment (`engineering/gcp-recovery.md`): Cloud Run reports
//! a create's execution cancelled, then runs its container, which takes the
//! lease, applies and creates the staging's service, and is stopped before
//! the state records it. The next start counts it dead and its replay
//! removes that service (the instance's deployer created it since the
//! seq's first start) at the `uid` found, then applies: `ready`, one
//! service. A labelled service no start created stays and ends the seq
//! `needs_attention`, as does one replaced under its name meanwhile. The
//! same holds of the migration job the stack declares: the dead start's own
//! is removed by its identity, another stays and is named with its own
//! commands.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    clock::Clock,
    faults::Faults,
    ops::LEASE_LIVENESS,
    staging::{ResultBlock, Status},
};
use sandcastle_gcp::double::run::End;
use serde_json::{Value, json};

use crate::gcp_world::{
    APPROVER, CONFIG, JOB, Runs, Serve, Stand, exchange, rest,
    tofu::DEPLOYER,
    walk::{create, events, pass, restarted},
};

const NAME: &str = "first";
const SERVICE: &str = "projects/p/locations/europe-west1/services/sc-first-hello";
const MIGRATE: &str = "projects/p/locations/europe-west1/jobs/sc-first-hello-migrate";

/// The approval `id` over REST, its execution not awaited.
async fn approve(serve: &Serve, id: &str) {
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{id}");
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
}

/// The services labelled for the staging (named after it), with their `uid`.
fn services_of(stand: &Stand) -> Vec<(String, String)> {
    let all = stand.google.services.services().into_iter();
    all.filter(|(s, _)| s.contains(NAME)).collect()
}

/// 49's sequence: `NAME`'s seq 1 approved, its execution reported
/// cancelled, its container run late, stopped mid-apply after it created
/// the service, before the state records it; `during` runs while it is
/// stopped there. Then its renewals stop for the liveness window: a pass
/// counts it dead and launches start 2, whose execution does what `then`
/// says, until the `Serve` given is dropped.
pub async fn late_apply(stand: &Arc<Stand>, during: impl FnOnce(&Stand), then: Runs) -> Serve {
    // the first start mid-second: a service created earlier in that second
    // is not the dead start's
    stand.clock.advance(Duration::from_millis(750));
    let serve = stand.serve(Faults::default());
    let waiting = create(stand, &serve, NAME, json!({})).await;
    stand.runs(Runs::Idle);
    approve(&serve, &waiting.approval.unwrap().id).await;
    let mut converges = stand.google.run.executions().into_iter();
    let first = converges.rfind(|r| r.job == JOB).unwrap();
    stand.google.run.end(&first.name, End::Cancelled);

    *stand.tofu.unrecorded.lock().unwrap() = true;
    let (applying, apply) = stand.faults.hold("mid-apply");
    let (late, ran) = (Arc::clone(stand), first.clone());
    let container = tokio::spawn(async move { late.container(&ran).await });
    applying.await.unwrap();
    let applied = events(&serve, NAME, 1).await;
    assert!(
        applied.iter().any(|e| e["event"] == "apply_bundle"),
        "{applied:#?}"
    );
    during(stand);
    container.abort();
    let _ = container.await;
    drop(apply);

    stand.clock.advance(LEASE_LIVENESS);
    stand.runs(then);
    let lines = pass(stand).await;
    assert!(restarted(&lines, NAME, 1, &first.name, 2), "{lines:#?}");
    serve
}

/// [`late_apply`]: what start 2 ended with.
async fn late_apply_then_recovery(stand: &Arc<Stand>, during: impl FnOnce(&Stand)) -> ResultBlock {
    let _serve = late_apply(stand, during, Runs::Converge).await;
    stand.finished().await.result.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_service_a_late_container_left_outside_the_state_is_recovered_alone() {
    let stand = Stand::new(CONFIG).await;
    let mut original = String::new();
    let result = late_apply_then_recovery(&stand, |stand| {
        let [(name, uid)] = services_of(stand).try_into().unwrap();
        assert_eq!(name, SERVICE);
        original = uid;
    })
    .await;
    assert_eq!(
        (result.seq, result.status),
        (1, Status::Ready),
        "{result:?}"
    );
    // deleted at the uid found, created anew by the replay
    let [(name, uid)] = services_of(&stand).try_into().unwrap();
    assert_eq!(name, SERVICE);
    assert_ne!(uid, original);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_no_start_created_stays_and_needs_attention_while_the_dead_starts_is_recovered() {
    let stand = Stand::new(CONFIG).await;
    let older = format!("{SERVICE}-older");
    let foreign = format!("{SERVICE}-foreign");
    let mut kept = Vec::new();
    let mut original = String::new();
    let result = late_apply_then_recovery(&stand, |stand| {
        original = stand.google.services.services()[SERVICE].clone();
        let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
        let services = &stand.google.services;
        // there before the seq's first start (by the deployer, in the
        // same second), and made by someone else in the dead start's apply
        let first = &stand.journal(NAME)["lease"]["first"];
        assert_ne!(first["nanos"], json!(0), "{first}");
        let second = Duration::from_secs(first["secs"].as_u64().unwrap());
        kept.push(services.service(&older, &labels, DEPLOYER, second));
        let now = stand.clock.now();
        kept.push(services.service(&foreign, &labels, "someone@example.com", now));
    })
    .await;
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    let attention = result.attention.unwrap();
    let mut named: Vec<_> = attention
        .resources
        .iter()
        .map(|r| (r.name.clone(), r.id.clone()))
        .collect();
    named.sort();
    assert_eq!(
        named,
        [
            (foreign.clone(), kept[1].clone()),
            (older.clone(), kept[0].clone())
        ]
    );
    for r in &attention.resources {
        assert!(r.import.starts_with("sandcastle import"), "{}", r.import);
        let delete = r.delete.as_deref().unwrap();
        assert!(delete.starts_with("gcloud run services delete"), "{delete}");
    }
    let services = stand.google.services.services();
    assert_eq!(
        (&services[&older], &services[&foreign]),
        (&kept[0], &kept[1])
    );
    // the dead start's own service was removed all the same
    assert!(
        !services.values().any(|uid| *uid == original),
        "{services:#?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_service_replaced_under_its_name_before_the_removal_stays() {
    let stand = Stand::new(CONFIG).await;
    let result = late_apply_then_recovery(&stand, |stand| {
        let now = stand.clock.now();
        stand
            .google
            .services
            .replace_after_get(SERVICE, DEPLOYER, now);
    })
    .await;
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    let attention = result.attention.unwrap();
    let [(name, uid)] = services_of(&stand).try_into().unwrap();
    let named: Vec<_> = attention
        .resources
        .iter()
        .map(|r| (&r.name, &r.id))
        .collect();
    assert_eq!(named, [(&name, &uid)]);
}

/// The stack declares hello's migration job: the late container's apply
/// left it outside the state beside the service; the replay removes both
/// (at the `uid`s found) and makes them anew, and runs the job once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_job_a_late_container_left_outside_the_state_is_recovered_alone() {
    let stand = Stand::new(CONFIG).await;
    *stand.tofu.migrate.lock().unwrap() = 1;
    let mut original = String::new();
    let result = late_apply_then_recovery(&stand, |stand| {
        original = stand.google.run.jobs()[MIGRATE].clone();
    })
    .await;
    assert_eq!(
        (result.seq, result.status),
        (1, Status::Ready),
        "{result:?}"
    );
    let jobs = stand.google.run.jobs();
    assert_ne!(jobs[MIGRATE], original, "{jobs:?}");
    let runs = stand.google.run.executions().into_iter();
    assert_eq!(runs.filter(|r| r.job == MIGRATE).count(), 1);
}

/// Labelled jobs of the staging outside its state that no dead start made
/// (one there before the seq's first start, one made by someone else) keep
/// their `uid`s and are named, each with its import and its `gcloud run
/// jobs delete`; the dead start's own job is removed all the same.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_no_start_created_stays_and_needs_attention_with_its_own_commands() {
    let stand = Stand::new(CONFIG).await;
    *stand.tofu.migrate.lock().unwrap() = 1;
    let older = format!("{MIGRATE}-older");
    let foreign = format!("{MIGRATE}-foreign");
    let mut kept = Vec::new();
    let mut original = String::new();
    let result = late_apply_then_recovery(&stand, |stand| {
        original = stand.google.run.jobs()[MIGRATE].clone();
        let labels = [("sandcastle", NAME), ("sandcastle-instance", "sc")];
        let run = &stand.google.run;
        let first = &stand.journal(NAME)["lease"]["first"];
        let second = Duration::from_secs(first["secs"].as_u64().unwrap());
        kept.push(run.labelled_job(&older, &labels, DEPLOYER, second, 1));
        let now = stand.clock.now();
        kept.push(run.labelled_job(&foreign, &labels, "someone@example.com", now, 1));
    })
    .await;
    assert_eq!(result.status, Status::NeedsAttention, "{result:?}");
    let attention = result.attention.unwrap();
    let mut named: Vec<_> = attention.resources.iter().collect();
    named.sort_by(|a, b| a.name.cmp(&b.name));
    let pairs: Vec<_> = named
        .iter()
        .map(|r| (r.name.clone(), r.id.clone()))
        .collect();
    assert_eq!(
        pairs,
        [
            (foreign.clone(), kept[1].clone()),
            (older.clone(), kept[0].clone())
        ]
    );
    for (r, id) in named.iter().zip([
        "sc-first-hello-migrate-foreign",
        "sc-first-hello-migrate-older",
    ]) {
        assert!(r.import.starts_with("sandcastle import"), "{}", r.import);
        assert!(r.import.ends_with(&format!(" {}", r.name)), "{}", r.import);
        let delete = format!("gcloud run jobs delete {id} --region europe-west1 --project p");
        assert_eq!(r.delete.as_deref(), Some(delete.as_str()));
    }
    let jobs = stand.google.run.jobs();
    assert_eq!((&jobs[&older], &jobs[&foreign]), (&kept[0], &kept[1]));
    assert!(!jobs.values().any(|uid| *uid == original), "{jobs:#?}");
}
