//! Migrations run in order after apply and before probes. For build, apply,
//! migration and probe failures, MCP reports the step, a bounded excerpt and
//! links to the full output. The router serves those links without a bearer
//! token. URLs from a successful apply remain available.

use crate::common;
use std::fmt::Write as _;

use common::{BASE, HELLO_PROBE, HELLO_URL, Harness, WEB_URL, block, sha};
use sandcastle_core::staging::{ResultBlock, StagingError, Status};
use serde_json::json;

const JOB: &str = "sandcastle_test_demo_hello_migrate";

/// Runs the staging's execution, moving the clock whenever it sleeps.
async fn run_ticking(h: &Harness, name: &str, seq: u64) -> ResultBlock {
    let converge = h.converge();
    let run = async { converge.run(name, seq).await.unwrap() };
    let tick = async {
        loop {
            h.clock.until_sleeping(1).await;
            h.advance(1);
        }
    };
    tokio::select! { r = run => r, () = tick => unreachable!() }
}

/// Creates `demo` and runs it to `failed` at `step`; the result is read
/// through `wait`.
async fn failed_at(h: &Harness, step: &str) -> StagingError {
    h.create("demo", json!({})).await.unwrap();
    run_ticking(h, "demo", 1).await;
    let result = block(h.wait("demo", 1, 0).await.unwrap());
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, step, "{error:?}");
    assert!(error.excerpt.lines().count() <= 40, "{}", error.excerpt);
    assert!(error.excerpt.len() <= 4096);
    assert_ne!(error.links, [] as [String; 0]);
    error
}

/// The full output behind a link, served as text without a token.
async fn full(h: &Harness, link: &str) -> String {
    let (status, content_type, body) = h.open(link).await;
    assert_eq!(status, 200, "{link}");
    assert_eq!(content_type, "text/plain; charset=utf-8");
    body
}

async fn urls(h: &Harness) -> Vec<String> {
    block(h.get("demo").await.unwrap())
        .urls
        .into_values()
        .collect()
}

fn numbered(n: usize, last: &str) -> String {
    let mut text = (1..n).fold(String::new(), |mut text, i| {
        writeln!(text, "#{i} step {i}").unwrap();
        text
    });
    text.push_str(last);
    text.push('\n');
    text
}

#[tokio::test]
async fn migrations_run_in_declared_order_after_the_apply_and_before_the_probes() {
    let h = Harness::new();
    *h.iac.jobs.lock().unwrap() = vec!["seed".into(), "hello_migrate".into(), "audit".into()];
    let result = h.ready("demo", json!({})).await;
    let order: Vec<String> = ["seed", "hello_migrate", "audit"]
        .iter()
        .map(|j| format!("sandcastle_test_demo_{j}"))
        .collect();
    assert_eq!(h.jobs.jobs(), order);
    // no probe request came before any job, and both came after
    assert!(h.jobs.runs.lock().unwrap().iter().all(|(_, p)| *p == 0));
    assert_eq!(h.targets.calls.lock().unwrap().len(), 2);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 1);
    assert_eq!(result.phases["migrate"], 6);
}

#[tokio::test]
async fn a_failing_job_fails_at_migrate_without_probing_and_keeps_the_urls() {
    let h = Harness::new();
    let output = numbered(60, "ERROR: relation \"greetings\" already exists");
    h.jobs
        .outputs
        .lock()
        .unwrap()
        .insert(JOB.into(), (42, output.clone()));
    let error = failed_at(&h, "migrate").await;
    assert_eq!(
        error.message,
        format!("migration job {JOB} exited with code 42")
    );
    assert_eq!(error.links.len(), 1);
    assert!(
        error.excerpt.ends_with("already exists"),
        "{}",
        error.excerpt
    );
    assert_eq!(error.excerpt.lines().count(), 40);
    assert!(error.links[0].starts_with(&format!("{BASE}/logs/demo/1/")));
    assert_eq!(full(&h, &error.links[0]).await, output);
    assert!(h.targets.calls.lock().unwrap().is_empty());
    let result = block(h.get("demo").await.unwrap());
    assert!(result.phases.contains_key("migrate") && !result.phases.contains_key("probe"));
    assert_eq!(urls(&h).await, [HELLO_URL, WEB_URL]);
}

#[tokio::test]
async fn a_successful_job_s_output_is_found_through_its_migrate_event() {
    let h = Harness::new();
    h.jobs.outputs.lock().unwrap().insert(
        JOB.into(),
        (0, "hello migrate: applied 001_create_greetings\n".into()),
    );
    h.ready("demo", json!({})).await;
    let logs = h.logs("demo", 1).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    let started = events
        .iter()
        .find(|e| e["event"] == "started" && e["step"] == "migrate")
        .unwrap();
    assert_eq!(started["job"], JOB);
    let ended = events
        .iter()
        .find(|e| e["event"] == "ended" && e["step"] == "migrate")
        .unwrap();
    assert_eq!(ended["job"], JOB);
    let link = ended["links"][0].as_str().unwrap();
    assert!(
        full(&h, link)
            .await
            .contains("applied 001_create_greetings")
    );
}

#[tokio::test]
async fn a_failing_build_shows_the_end_of_its_output_and_links_all_of_it() {
    let h = Harness::new();
    let output = numbered(
        120,
        "ERROR: failed to solve: process \"/bin/sh -c exit 1\" did not complete successfully",
    );
    *h.builder.fail.lock().unwrap() = Some(output.clone());
    let error = failed_at(&h, "build").await;
    assert_eq!(error.message, "buildx build failed");
    assert!(
        error.excerpt.starts_with("#81 step 81\n"),
        "{}",
        error.excerpt
    );
    assert!(error.excerpt.ends_with("did not complete successfully"));
    assert_eq!(full(&h, &error.links[0]).await, output);
    assert_eq!(urls(&h).await, [] as [String; 0]);
}

#[tokio::test]
async fn a_failing_apply_shows_the_iac_error_and_links_the_iac_run() {
    let h = Harness::new();
    *h.iac.fail.lock().unwrap() =
        Some("Error: container exited immediately\n\n  with docker_container.hello".into());
    let error = failed_at(&h, "apply").await;
    assert_eq!(error.message, "tofu apply failed");
    assert!(
        error
            .excerpt
            .contains("Error: container exited immediately")
    );
    let output = full(&h, &error.links[0]).await;
    assert!(output.contains("docker_container.hello: Creation complete"));
    assert!(output.ends_with("with docker_container.hello\n"));
    assert_eq!(urls(&h).await, [] as [String; 0]);
    assert_eq!(h.jobs.jobs(), [] as [String; 0]);
}

#[tokio::test]
async fn a_fetch_or_launch_failure_before_any_output_is_its_own_excerpt_and_record() {
    for launch in [false, true] {
        let h = Harness::new();
        let cause = if launch {
            let cause = "starting buildx: No such file or directory (os error 2)";
            *h.builder.launch.lock().unwrap() = Some(cause.into());
            cause
        } else {
            let cause = "GET /repos/demo/infra/tarball: connection reset by peer";
            *h.github.fetch_fails.lock().unwrap() = Some(cause.into());
            cause
        };
        // the stack is fetched first, for the trust check
        let step = if launch { "build" } else { "trust" };
        let error = failed_at(&h, step).await;
        assert_eq!(error.message, cause);
        assert_eq!(error.excerpt, cause);
        assert_eq!(full(&h, &error.links[0]).await, cause);
    }
}

#[tokio::test]
async fn a_probe_with_a_bad_status_shows_the_url_status_and_body() {
    let h = Harness::new();
    h.targets
        .answer(HELLO_PROBE, 503, "Service Unavailable: warming up");
    let error = failed_at(&h, "probe").await;
    assert_eq!(
        error.excerpt,
        format!("GET {HELLO_PROBE}\nstatus 503\nService Unavailable: warming up")
    );
    let attempts = full(&h, &error.links[0]).await;
    assert!(attempts.matches("status 503").count() > 1, "{attempts}");
    assert_eq!(urls(&h).await, [HELLO_URL, WEB_URL]);
}

#[tokio::test]
async fn a_probe_whose_long_page_lacks_the_sha_keeps_the_url_and_200_and_shortens_the_body() {
    let h = Harness::new();
    let page = (0..500).fold(String::new(), |mut page, i| {
        writeln!(page, "<p>row {i}</p>").unwrap();
        page
    });
    h.targets.answer(HELLO_PROBE, 200, &page);
    let error = failed_at(&h, "probe").await;
    let head = format!(
        "GET {HELLO_PROBE}\nstatus 200, body without {:?}\n<p>row 0</p>\n",
        sha("hello-main")
    );
    assert!(error.excerpt.starts_with(&head), "{}", error.excerpt);
    assert!(error.excerpt.ends_with("[… body shortened]"));
    assert!(full(&h, &error.links[0]).await.contains("<p>row 499</p>"));
}

#[tokio::test]
async fn a_probe_target_that_never_answers_shows_the_timeout() {
    let h = Harness::new();
    *h.targets.hang.lock().unwrap() = true;
    let error = failed_at(&h, "probe").await;
    assert!(
        error
            .excerpt
            .starts_with(&format!("GET {HELLO_PROBE}\nno answer within ")),
        "{}",
        error.excerpt
    );
    assert!(full(&h, &error.links[0]).await.contains("no answer"));
}

#[tokio::test]
async fn an_output_over_a_mebibyte_is_served_whole_and_its_tail_is_the_excerpt() {
    let h = Harness::new();
    let line = "x".repeat(99);
    let mut output = format!("{line}\n").repeat(8_000);
    output.push_str("THE MIDDLE OF THE BUILD\n");
    output.push_str(&format!("{line}\n").repeat(8_000));
    output.push_str("ERROR: the tail of the build\n");
    assert!(output.len() > 1 << 20);
    *h.builder.fail.lock().unwrap() = Some(output.clone());
    let error = failed_at(&h, "build").await;
    assert!(error.excerpt.ends_with("ERROR: the tail of the build"));
    assert_eq!(full(&h, &error.links[0]).await, output);
}

#[tokio::test]
async fn an_unknown_or_malformed_link_is_not_found() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    for path in [
        format!("/logs/demo/1/{}", "0".repeat(32)),
        "/logs/demo/1/abc".into(),
        format!("/logs/Demo/1/{}", "0".repeat(32)),
        "/logs/demo/x/0".into(),
    ] {
        let (status, _, _) = h.open(&format!("{BASE}{path}")).await;
        assert_eq!(status, 404, "{path}");
    }
}

#[tokio::test]
async fn a_destroy_that_leaves_remnants_links_its_output_and_a_failing_one_that_leaves_none_destroys()
 {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    h.docker.load("sidecar", "");
    h.docker
        .run("stray-sidecar", "demo", "test", "sidecar", "x", "sidecar");
    let result = h.destroyed("demo").await;
    let error = result.error.unwrap();
    assert_eq!(error.step, "destroy");
    assert!(error.message.contains("stray-sidecar"));
    assert!(
        error.excerpt.ends_with("Destroy complete!"),
        "{}",
        error.excerpt
    );
    assert_eq!(error.links.len(), 1);
    let output = full(&h, &error.links[0]).await;
    assert!(output.contains("docker_container.hello: Destruction complete"));
    // the step links that same record, once
    let logs = h.logs("demo", 2).await.unwrap();
    let ended = &logs["events"][5];
    assert_eq!(ended["links"], json!(error.links));

    h.docker.remove("stray-sidecar");
    h.ready("again", json!({})).await;
    *h.iac.destroy_fails.lock().unwrap() = Some("Error: timeout waiting for the daemon".into());
    let result = h.destroyed("again").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    // the failed destroy's output is still linked from its step
    let logs = h.logs("again", 2).await.unwrap();
    let ended = &logs["events"][5];
    assert_eq!(
        (&ended["event"], &ended["step"]),
        (&json!("ended"), &json!("destroy"))
    );
    let link = ended["links"][0].as_str().unwrap();
    assert!(
        full(&h, link)
            .await
            .ends_with("timeout waiting for the daemon\n")
    );
}

#[tokio::test]
async fn a_destroy_whose_check_errors_still_links_the_destroy_output() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    *h.docker.down.lock().unwrap() = true;
    let result = h.destroyed("demo").await;
    let error = result.error.unwrap();
    assert_eq!(error.step, "destroy");
    // the real remnant check names its tool; the daemon's words are its output
    assert!(
        error.message.contains("docker ps failed"),
        "{}",
        error.message
    );
    assert!(
        error
            .excerpt
            .contains("Cannot connect to the Docker daemon"),
        "{}",
        error.excerpt
    );
    let logs = h.logs("demo", 2).await.unwrap();
    let ended = &logs["events"][5];
    assert_eq!(ended["step"], "destroy");
    let mut outputs = Vec::new();
    for link in ended["links"].as_array().unwrap() {
        outputs.push(full(&h, link.as_str().unwrap()).await);
    }
    assert!(
        outputs.iter().any(|o| o.ends_with("Destroy complete!\n")),
        "{outputs:?}"
    );
}

#[tokio::test]
async fn a_staging_failed_at_migrate_is_destroyed_with_its_job_container() {
    let h = Harness::new();
    h.jobs
        .outputs
        .lock()
        .unwrap()
        .insert(JOB.into(), (1, "boom\n".into()));
    failed_at(&h, "migrate").await;
    assert!(h.docker.has(JOB, "demo", "test"));
    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Destroyed, "{:?}", result.error);
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
    assert!(!h.iac.state_dir.join("demo.tfstate").exists());
}

#[tokio::test]
async fn a_stopped_job_container_left_behind_fails_the_destroy_until_it_is_removed() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    let left = "sandcastle_test_demo_old_migrate";
    h.docker.create(left, "demo", "test");
    let result = h.destroyed("demo").await;
    assert_eq!(result.status, Status::Failed);
    assert!(result.error.unwrap().message.contains(left));
    h.docker.remove(left);
    let result = h.destroyed("demo").await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
}

#[tokio::test]
async fn staging_limits_keep_the_probe_error_excerpt_and_full_output_link() {
    let h = Harness::new();
    let needle = "x".repeat(131_073);
    *h.iac.probe_contains.lock().unwrap() = Some(needle.clone());
    h.targets.answer(HELLO_PROBE, 200, "not ready");
    let error = failed_at(&h, "probe").await;
    assert_eq!(error.message.matches(&needle).count(), 2);
    assert!(h.store.dump()["events/demo/1"].value.len() <= 256 * 1024);
    let log = h.logs("demo", 1).await.unwrap();
    let events = log["events"].as_array().unwrap();
    let failed = &events[events.len() - 2];
    assert_eq!(failed["event"], "failed");
    assert_eq!(failed["step"], "probe");
    assert!(failed["message"].as_str().unwrap().contains("[truncated]"));
    assert_eq!(failed["excerpt"], error.excerpt);
    assert_eq!(failed["links"], json!(error.links));
    assert!(full(&h, &error.links[0]).await.contains(&needle));
    assert_eq!(events.last().unwrap()["status"], "failed");
}
