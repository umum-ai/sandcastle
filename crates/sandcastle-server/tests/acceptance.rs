//! The skeleton's behaviour over MCP: create resolves and pins refs, one
//! execution builds, applies and probes from the pinned SHAs, and get/wait
//! return the result block (PRD §6.1, §6.6, §7.3, §9).

mod common;

use std::time::Duration;

use common::{Harness, PROBED, PUBLISHED, block, sha};
use sandcastle_core::staging::Status;
use serde_json::json;

const HELLO: &str = "demo/hello";

#[tokio::test]
async fn a_plain_create_pins_main_and_starts_one_execution() {
    let h = Harness::new();
    let handle = h.create("demo", json!({})).await.unwrap();
    assert_eq!(handle, json!({"name": "demo", "seq": 1}));

    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::Converging);
    let hello = &result.composition["hello"];
    assert_eq!(
        (hello.requested.as_str(), hello.sha.as_str()),
        ("main", sha("hello-main").as_str())
    );
    assert_eq!(*h.executor.starts.lock().unwrap(), [("demo".to_owned(), 1)]);
}

#[tokio::test]
async fn an_override_by_branch_or_by_sha_pins_that_sha() {
    let h = Harness::new();
    let feature = sha("hello-feature");
    h.create("by-branch", json!({"hello": "feature"}))
        .await
        .unwrap();
    h.create("by-sha", json!({"hello": feature})).await.unwrap();
    for (name, requested) in [("by-branch", "feature"), ("by-sha", feature.as_str())] {
        let hello = &block(h.get(name).await.unwrap()).composition["hello"];
        assert_eq!(
            (hello.requested.as_str(), hello.sha.as_str()),
            (requested, feature.as_str())
        );
    }
}

#[tokio::test]
async fn an_execution_that_cannot_start_fails_the_staging_at_start() {
    let h = Harness::new();
    *h.executor.fail.lock().unwrap() = Some("no such file: sandcastle".into());
    h.create("demo", json!({})).await.unwrap();
    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(
        (error.step.as_str(), error.message.as_str()),
        ("start", "no such file: sandcastle")
    );
    assert!(h.executor.starts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn converge_works_from_the_pinned_shas_after_the_branches_move() {
    let h = Harness::new();
    h.create("demo", json!({"hello": "feature"})).await.unwrap();
    let (feature, stack) = (sha("hello-feature"), sha("infra-main"));
    h.github
        .set_branch(HELLO, "feature", &sha("hello-feature-2"));
    h.github
        .set_branch("demo/infra", "main", &sha("infra-main-2"));
    h.targets.answer(PROBED, 200, &sha("hello-main"));

    let result = h.converge().run("demo", 1).await.unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);

    let builds = h.builder.builds.lock().unwrap().clone();
    assert_eq!(builds.len(), 1);
    assert_eq!(builds[0].commit, format!("{HELLO}@{feature}"));
    assert_eq!(builds[0].request.service, "hello");
    assert_eq!(builds[0].request.dockerfile, "Dockerfile");
    assert!(
        builds[0]
            .request
            .args
            .values()
            .all(|v| !v.contains(&feature))
    );

    let applies = h.iac.applies.lock().unwrap().clone();
    assert_eq!(applies.len(), 1);
    let apply = &applies[0];
    assert_eq!(apply.module, format!("# demo/infra@{stack}"));
    assert!(apply.request.dir.ends_with("stack"));
    let inputs = &apply.request.inputs;
    assert_eq!(inputs.name, "demo");
    assert_eq!(inputs.images["hello"], format!("image-of-{feature}"));
    assert!(inputs.assets.is_empty());
    assert_eq!(inputs.refs["hello"], feature);
    assert_eq!(apply.request.env, h.config.env);
    assert_eq!(apply.request.env["TF_VAR_instance"], "test");
}

#[tokio::test]
async fn ready_shows_urls_phases_and_composition_through_get_and_wait() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(
        block(h.get("demo").await.unwrap()).status,
        Status::Converging
    );
    h.targets.answer(
        PROBED,
        200,
        &format!("hello from main\nsha: {}", sha("hello-main")),
    );
    h.converge().run("demo", 1).await.unwrap();

    let got = h.get("demo").await.unwrap();
    assert_eq!(h.wait("demo", 1, 60).await.unwrap(), got);
    let result = block(got);
    assert_eq!(result.status, Status::Ready);
    assert_eq!(result.urls["hello"], PUBLISHED);
    assert_eq!(result.composition["hello"].sha, sha("hello-main"));
    assert_eq!(result.error, None);
    let phases: Vec<(&str, u64)> = result
        .phases
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    assert_eq!(
        phases,
        [("apply", 7), ("build", 5), ("probe", 0), ("resolve", 0)]
    );
}

#[tokio::test]
async fn a_probe_with_the_wrong_body_keeps_the_staging_converging_until_it_holds() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.targets.answer(PROBED, 200, "starting");
    h.targets.answer(PUBLISHED, 200, &sha("hello-main"));
    let converge = h.converge();
    let run = async { converge.run("demo", 1).await.unwrap() };
    let watch = async {
        for _ in 0..3 {
            h.clock.until_sleeping(1).await;
            assert_eq!(
                block(h.get("demo").await.unwrap()).status,
                Status::Converging
            );
            h.advance(1);
        }
        h.clock.until_sleeping(1).await;
        h.targets
            .answer(PROBED, 200, &format!("sha: {}", sha("hello-main")));
        h.advance(1);
    };
    let (result, ()) = tokio::join!(run, watch);
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(result.phases["probe"], 4);
    let calls = h.targets.calls.lock().unwrap();
    assert_eq!(calls.len(), 5);
    assert!(calls.iter().all(|url| url == PROBED));
}

#[tokio::test]
async fn a_probe_that_never_holds_fails_at_its_deadline() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.targets.answer(PROBED, 503, "");
    let converge = h.converge();
    let run = async { converge.run("demo", 1).await.unwrap() };
    let started = std::cell::Cell::new(None);
    let tick = async {
        h.clock.until_sleeping(1).await;
        started.set(Some(h.now()));
        h.advance(29);
        h.clock.until_sleeping(1).await;
        assert_eq!(
            block(h.get("demo").await.unwrap()).status,
            Status::Converging
        );
        h.advance(1);
    };
    let (result, ()) = tokio::join!(run, tick);
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "probe");
    assert!(
        error.message.contains(PROBED) && error.message.contains("503"),
        "{}",
        error.message
    );
    assert_eq!(h.now() - started.get().unwrap(), Duration::from_secs(30));
    assert_eq!(
        block(h.get("demo").await.unwrap()).error.unwrap().step,
        "probe"
    );
}

#[tokio::test]
async fn a_probe_still_pending_at_its_deadline_fails_the_staging_there() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    *h.targets.hang.lock().unwrap() = true;
    let converge = h.converge();
    let run = async { converge.run("demo", 1).await.unwrap() };
    let tick = async {
        h.clock.until_sleeping(1).await;
        let started = h.now();
        h.advance(30); // the request is still pending
        started
    };
    let (result, started) = tokio::join!(run, tick);
    assert_eq!(h.now() - started, Duration::from_secs(30));
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "probe");
    assert!(error.message.contains("no answer"), "{}", error.message);
    assert_eq!(h.targets.calls.lock().unwrap().len(), 1);
    assert_eq!(block(h.get("demo").await.unwrap()).status, Status::Failed);
}

#[tokio::test]
async fn a_matching_answer_after_the_deadline_does_not_make_the_staging_ready() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.targets
        .answer(PROBED, 200, &format!("sha: {}", sha("hello-main")));
    *h.targets.takes.lock().unwrap() = Duration::from_secs(31);
    let result = h.converge().run("demo", 1).await.unwrap();
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "probe");
    assert!(
        error.message.contains("after the deadline"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn a_failing_build_or_apply_ends_failed_with_its_step_and_message() {
    for (step, message) in [
        ("build", "Dockerfile:3: unknown instruction"),
        ("apply", "Error: port is already allocated"),
    ] {
        let h = Harness::new();
        let fail = if step == "build" {
            &h.builder.fail
        } else {
            &h.iac.fail
        };
        *fail.lock().unwrap() = Some(message.into());
        h.create("demo", json!({})).await.unwrap();
        h.converge().run("demo", 1).await.unwrap();
        let result = block(h.wait("demo", 1, 0).await.unwrap());
        assert_eq!(result.status, Status::Failed);
        let error = result.error.unwrap();
        assert_eq!(
            (error.step.as_str(), error.message.as_str()),
            (step, message)
        );
        if step == "build" {
            assert!(h.iac.applies.lock().unwrap().is_empty());
        }
        assert!(h.targets.calls.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn wait_returns_at_the_terminal_status() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.targets.answer(PROBED, 200, &sha("hello-main"));
    let start = h.now();
    let wait = async { h.wait("demo", 1, 900).await.unwrap() };
    let converge = async {
        h.clock.until_sleeping(1).await;
        h.converge().run("demo", 1).await.unwrap();
        h.advance(1);
    };
    let (result, ()) = tokio::join!(wait, converge);
    assert_eq!(block(result).status, Status::Ready);
    // 12s of build and apply, then the next poll.
    assert_eq!(h.now() - start, Duration::from_secs(13));
}

#[tokio::test]
async fn wait_returns_the_current_state_at_its_timeout() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let start = h.now();
    let wait = async { h.wait("demo", 1, 3).await.unwrap() };
    let tick = async {
        for _ in 0..3 {
            h.clock.until_sleeping(1).await;
            h.advance(1);
        }
    };
    let (result, ()) = tokio::join!(wait, tick);
    assert_eq!(block(result).status, Status::Converging);
    assert_eq!(h.now() - start, Duration::from_secs(3));
}

#[tokio::test]
async fn a_refused_create_writes_nothing_and_starts_nothing() {
    let h = Harness::new();
    h.create("taken", json!({})).await.unwrap();
    let before = h.store.dump();
    for (name, overrides, code) in [
        ("Bad_Name", json!({}), "invalid_name"),
        ("x", json!({}), "invalid_name"),
        ("taken", json!({}), "already_exists"),
        ("other", json!({"nope": "main"}), "unknown_service"),
        (
            "other",
            json!({"hello": "no-such-branch"}),
            "unresolved_ref",
        ),
        (
            "other",
            json!({"hello": sha("never-pushed")}),
            "unresolved_ref",
        ),
    ] {
        let error = h.create(name, overrides).await.unwrap_err();
        assert!(error.starts_with(&format!("{code}: ")), "{name}: {error}");
        assert_eq!(h.store.dump(), before, "{name}");
    }
    assert_eq!(h.executor.starts.lock().unwrap().len(), 1);
    assert!(h.github.fetches.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_read_is_an_immediate_error_that_changes_nothing() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let before = h.store.dump();
    let start = h.now();
    for (error, code) in [
        (h.wait("demo", 1, 901).await, "invalid_timeout"),
        (h.wait("demo", 2, 60).await, "not_found"),
        (h.wait("nope", 1, 60).await, "not_found"),
        (h.get("nope").await, "not_found"),
    ] {
        let error = error.unwrap_err();
        assert!(error.starts_with(&format!("{code}: ")), "{error}");
    }
    assert_eq!(h.now(), start);
    assert_eq!(h.store.dump(), before);
}
