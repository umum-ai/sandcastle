//! Whole stagings on `gcp` settings whose reads of Cloud Build, Artifact
//! Registry, Secret Manager and Cloud Storage meet a short fault: the seq
//! ends as without it, and no credential a service gave is shown.

use std::{sync::Arc, time::Duration};

use axum::http::{StatusCode, Uri};
use sandcastle_core::{faults::Faults, ops::POLL, staging::Status};
use sandcastle_gcp::double::faults::{Asked, Fault};
use serde_json::{Value, json};

use crate::{
    gcp_migrations::opened,
    gcp_world::{
        APPROVER, CONFIG, JOB, PROJECT, Serve, Stand,
        assets::{SITE, files},
        exchange,
        read_state::FOUNDATION,
        rest,
        secrets::{TOKEN_SECRET, UNREACHABLE, built_with, mapped},
        walk::{approve, create, last_execution, pass, repeating, restarted},
    },
};

const NAME: &str = "first";
const DOWN: Fault = Fault::Status(503);

/// The executions of `converge` Cloud Run has.
fn converges(stand: &Stand) -> usize {
    let all = stand.google.run.executions().into_iter();
    all.filter(|e| e.args[0] == "converge").count()
}

fn times(stand: &Stand, asked: Asked) -> usize {
    let all = stand.google.faults.asked().into_iter();
    all.filter(|a| *a == asked).count()
}

/// The stack's one apply got the files of `site`.
fn applied_once(stand: &Stand) {
    let applies = stand.tofu.applies.lock().unwrap().clone();
    assert_eq!(applies.len(), 1, "{applies:#?}");
    assert_eq!(applies[0].assets["site"], files());
}

/// The create of [`NAME`] approved, its build held on Cloud Build and
/// polled: the build's id.
async fn building(stand: &Arc<Stand>, serve: &Serve) -> String {
    let waiting = create(stand, serve, NAME, json!({})).await;
    stand.google.build.hold_builds();
    let approver = exchange(&serve.router, APPROVER).await;
    let path = format!("/v1/approvals/{}", waiting.approval.unwrap().id);
    let (status, body) = rest(&serve.router, "POST", &path, &approver, Value::Null).await;
    assert_eq!(status, 200, "{body}");
    // the build's poll, and the lease's renewal
    stand.clock.until_sleeping(2).await;
    let [build] = stand.google.build.builds().try_into().unwrap();
    build["id"].as_str().unwrap().to_owned()
}

/// An asset build with both kinds of build secrets, an env secret and a
/// shared state, every read of them met by one short fault: `ready`, by the
/// execution the approval started, with one build and one apply.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_short_fault_on_each_read_leaves_the_create_ready() {
    let mapping = "pkg: demo-pkg, access: builder-access-token";
    let config = built_with(SITE, "site", "pkg, access", mapping);
    let config = mapped(&config, "TF_VAR_key: demo-key");
    let state = format!("read_state: [{FOUNDATION}]\nlimits:");
    let stand = Stand::new(&config.replace("limits:", &state)).await;
    stand.export_site();
    stand.share(FOUNDATION, "found");
    for (secret, value) in [("demo-pkg", "pkg"), ("demo-key", "key")] {
        stand.google.secrets.add(PROJECT, secret, value);
    }
    // two pages of versions
    for _ in 0..3 {
        stand.google.secrets.add(PROJECT, TOKEN_SECRET, "young");
    }
    let serve = stand.serve(Faults::default());
    let waiting = create(&stand, &serve, NAME, json!({})).await;
    let reads = [
        Asked::Secret,
        Asked::Versions,
        Asked::MoreVersions,
        Asked::Build,
        Asked::Tag,
        Asked::Digest,
        Asked::Manifest,
        Asked::Permissions,
        Asked::State,
        Asked::SecretValue,
    ];
    let before = reads.map(|r| times(&stand, r));
    for read in reads {
        stand.google.faults.meet(read, DOWN, 1);
    }
    stand.google.faults.meet(Asked::Blob, Fault::Cut, 1);
    let approval = waiting.approval.unwrap();
    let result = repeating(&stand, approve(&stand, &serve, &approval.id))
        .await
        .1;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    for (read, before) in reads.into_iter().zip(before) {
        assert!(times(&stand, read) >= before + 2, "{read:?} met none");
    }
    assert_eq!(times(&stand, Asked::Blob), 2);
    assert_eq!(converges(&stand), 2, "the create's and the approval's");
    assert_eq!(stand.google.build.builds().len(), 1);
    assert_eq!(stand.google.iam.mints().len(), 1);
    applied_once(&stand);
}

/// A build of an hour whose poll meets a short fault every ten minutes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_build_with_a_fault_now_and_then_is_ready() {
    let stand = Stand::new(SITE).await;
    // Leave room for the hour of polling, retries and the ten-minute shutdown reserve.
    stand
        .google
        .run
        .timeout(JOB, Duration::from_mins(75).as_secs());
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let build = building(&stand, &serve).await;
    let pause = Duration::from_secs(5);
    for _ in 0..6 {
        stand.clock.until_sleeping_for(POLL).await;
        stand.google.faults.meet(Asked::Build, DOWN, 1);
        stand.clock.advance(POLL);
        stand.clock.until_sleeping_for(pause).await;
        stand.clock.advance(pause);
        stand.clock.until_sleeping_for(POLL).await;
        stand.clock.advance(Duration::from_mins(10));
    }
    stand.clock.until_sleeping_for(POLL).await;
    stand.google.build.finish(&build, "SUCCESS");
    stand.clock.advance(POLL);
    let result = stand.finished().await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
    assert_eq!(converges(&stand), 2, "the create's and the approval's");
    assert_eq!(stand.google.build.builds().len(), 1);
    applied_once(&stand);
}

/// The build of a dead execution, looked for by its attempt's tag: a fault
/// of that search, and one of its bundle's tag, build nothing again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fault_while_a_dead_executions_build_is_looked_for_builds_nothing_again() {
    let stand = taken_up(Asked::Builds, |_| {}).await;
    assert_eq!(times(&stand, Asked::Builds), 2);
}

/// The same with the build on the second page of that list, its first empty
/// each time it is asked for: the fault repeats the second page alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dead_executions_build_on_a_later_page_is_taken_up() {
    let stand = taken_up(Asked::MoreBuilds, |stand| stand.google.build.search()).await;
    let asked = [Asked::Builds, Asked::MoreBuilds].map(|a| times(&stand, a));
    assert_eq!(asked, [1, 2]);
}

/// An execution killed while it polls its build, which then ends: the next
/// start, its first request `search` met by a fault and one of the bundle's
/// tag too, is `ready` on that very build. `scripted` first.
async fn taken_up(search: Asked, scripted: impl FnOnce(&Stand)) -> Arc<Stand> {
    let stand = Stand::new(SITE).await;
    scripted(&stand);
    stand.export_site();
    let serve = stand.serve(Faults::default());
    let build = building(&stand, &serve).await;
    let dead = last_execution(&stand);
    stand.freeze(&dead).await;
    stand.google.build.finish(&build, "SUCCESS");
    stand.cancel(&dead).await;
    stand.google.faults.meet(search, DOWN, 1);
    stand.google.faults.meet(Asked::Tag, DOWN, 1);
    let lines = pass(&stand).await;
    assert!(restarted(&lines, NAME, 1, &dead, 2), "{lines:#?}");
    let result = repeating(&stand, stand.finished()).await.result.unwrap();
    assert_eq!(result.status, Status::Ready, "{result:?}");
    assert_eq!(times(&stand, Asked::Tag), 2);
    assert_eq!(converges(&stand), 3, "the dead one's successor alone");
    let [only] = stand.google.build.builds().try_into().unwrap();
    assert_eq!(only["id"], build);
    applied_once(&stand);
    stand
}

/// The registry redirects a bundle's blob to an address that holds a
/// temporary credential, whose answer quotes it, or where nothing listens:
/// used up, the download fails the step `iac`, and that credential is in no
/// result, excerpt or full output.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_address_a_download_is_redirected_to_is_never_shown() {
    let deaf = tokio::net::TcpSocket::new_v4().unwrap();
    deaf.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let quoting = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ats = [deaf.local_addr().unwrap(), quoting.local_addr().unwrap()];
    let quote = |uri: Uri| async move { (StatusCode::SERVICE_UNAVAILABLE, uri.to_string()) };
    let router = axum::Router::new().fallback(quote);
    tokio::spawn(async move { axum::serve(quoting, router).await });
    for at in ats {
        let stand = Stand::new(SITE).await;
        stand.export_site();
        let serve = stand.serve(Faults::default());
        let waiting = create(&stand, &serve, NAME, json!({})).await;
        let to = format!("http://{at}/elsewhere?X-Goog-Signature=recognisable").leak();
        (stand.google.faults).meet(Asked::Blob, Fault::Redirect(to), usize::MAX);
        let approval = waiting.approval.unwrap();
        let result = repeating(&stand, approve(&stand, &serve, &approval.id))
            .await
            .1;
        assert_eq!(result.status, Status::Failed, "{result:?}");
        let error = result.error.clone().unwrap();
        assert_eq!(error.step, "iac", "{error:?}");
        let full = opened(&serve, &error.links[0]).await;
        assert!(full.contains("times, the last time: "), "{full}");
        let shown = serde_json::to_string(&result).unwrap() + &full;
        for part in ["recognisable", "elsewhere", &at.to_string()] {
            assert!(!shown.contains(part), "{shown}");
        }
    }
}

/// A pass judges the secrets of a pending config by one request each,
/// whatever they meet, its clock never moved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pass_asks_once_for_each_secret() {
    let stand = Stand::new(CONFIG).await;
    let serve = stand.serve(Faults::default());
    let path = "/_stand/repos/demo/control/default-branch";
    stand.on_fake(path, &format!("branch={UNREACHABLE}")).await;
    stand.google.faults.meet(Asked::Secret, DOWN, usize::MAX);
    pass(&stand).await;
    assert_eq!(times(&stand, Asked::Secret), 2, "absent-key and off-key");
    let approver = exchange(&serve.router, APPROVER).await;
    let (_, config) = rest(&serve.router, "GET", "/v1/config", &approver, Value::Null).await;
    let problems = config["pending"]["problems"].to_string();
    assert!(
        problems.contains("the secret off-key: answered 503"),
        "{config}"
    );
}
