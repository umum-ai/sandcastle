//! Create over MCP: create resolves and pins the refs of both services, one
//! execution builds, applies and probes from the pinned SHAs, and get/wait
//! return the result block (PRD §6.1, §6.6, §7.3, §9).

use crate::common;

use std::time::Duration;

use common::{HELLO_PROBE, HELLO_URL, Harness, TTL, WEB_URL, block, sha};
use sandcastle_core::staging::Status;
use serde_json::json;

const HELLO: &str = "demo/hello";

#[tokio::test]
async fn a_plain_create_pins_main_and_starts_one_execution() {
    let h = Harness::new();
    let handle = h.create("demo", json!({})).await.unwrap();
    assert_eq!(
        (&handle["name"], &handle["seq"]),
        (&json!("demo"), &json!(1))
    );

    let result = block(h.get("demo").await.unwrap());
    assert_eq!(result.status, Status::Converging);
    for svc in ["hello", "web"] {
        let pinned = &result.composition[svc];
        assert_eq!(
            (pinned.requested.as_str(), pinned.sha.as_str()),
            ("main", sha(&format!("{svc}-main")).as_str())
        );
    }
    assert_eq!(*h.executor.starts.lock().unwrap(), [("demo".to_owned(), 1)]);
}

#[tokio::test]
async fn two_services_with_one_override_reach_ready_with_distinct_shas_and_an_expiry() {
    let h = Harness::new();
    let created = h.now().as_secs();
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(
        (&handle["name"], &handle["seq"]),
        (&json!("demo"), &json!(1))
    );
    assert_eq!(created, 1_800_000_000); // 2027-01-15T08:00:00Z
    let converging = block(h.get("demo").await.unwrap());
    assert_eq!(converging.expires_at, "2027-01-15T08:02:00Z"); // + the TTL of 2m
    assert_eq!(TTL, 120);

    h.run("demo", 1).await;
    let result = block(h.wait("demo", 1, 0).await.unwrap());
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    let pins: Vec<(&str, &str, &str)> = result
        .composition
        .iter()
        .map(|(svc, p)| (svc.as_str(), p.requested.as_str(), p.sha.as_str()))
        .collect();
    let (hello, web) = (sha("hello-main"), sha("web-feature"));
    assert_eq!(
        pins,
        [
            ("hello", "main", hello.as_str()),
            ("web", "feature", web.as_str())
        ]
    );
    assert_ne!(hello, web);
    assert_eq!(result.urls["hello"], HELLO_URL);
    assert_eq!(result.urls["web"], WEB_URL);
    assert_eq!(result.urls.len(), 2);
    assert_eq!(result.expires_at, "2027-01-15T08:02:00Z");
    // Each service's probe found that service's own SHA on its page.
    let calls = h.targets.calls.lock().unwrap().clone();
    assert_eq!(calls, [format!("{HELLO_URL}/"), format!("{WEB_URL}/")]);
}

#[tokio::test]
async fn a_service_showing_a_sha_other_than_its_pinned_one_keeps_the_staging_from_ready() {
    let h = Harness::new();
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    // hello shows its SHA; web shows main's, not the feature SHA it is pinned to.
    h.docker
        .shows
        .lock()
        .unwrap()
        .insert("web".into(), sha("web-main"));
    let converge = h.converge();
    let run = async { converge.run("demo", 1).await.unwrap() };
    let tick = async {
        loop {
            h.clock.until_sleeping(1).await;
            h.advance(1);
        }
    };
    let result = tokio::select! { r = run => r, () = tick => unreachable!() };
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert_eq!(error.step, "probe");
    assert!(
        error.message.contains(WEB_URL) && error.message.contains(&sha("web-feature")),
        "{}",
        error.message
    );
    let calls = h.targets.calls.lock().unwrap();
    assert_eq!(calls.iter().filter(|u| u.starts_with(HELLO_URL)).count(), 1);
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
    let mut moved = h.github.tree(&feature);
    moved.insert(
        "greeting.txt".into(),
        ("hello from feature 2\n".into(), false),
    );
    h.github
        .set_commit(HELLO, "feature", &sha("hello-feature-2"), moved);
    h.github
        .set_branch("demo/infra", "main", &sha("infra-main-2"));

    let result = h.converge().run("demo", 1).await.unwrap();
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);

    let builds = h.builder.builds.lock().unwrap().clone();
    assert_eq!(builds.len(), 2);
    assert_eq!(builds[0].greeting, "hello from feature\n");
    assert_eq!(builds[1].greeting, "web from main\n");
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
    assert_eq!(inputs.images["hello"], builds[0].digest);
    assert!(inputs.assets.is_empty());
    assert_eq!(inputs.refs["hello"], feature);
    assert_eq!(inputs.refs["web"], sha("web-main"));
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
    h.converge().run("demo", 1).await.unwrap();

    let got = h.get("demo").await.unwrap();
    assert_eq!(h.wait("demo", 1, 60).await.unwrap(), got);
    let result = block(got);
    assert_eq!(result.status, Status::Ready);
    assert_eq!(result.urls["hello"], HELLO_URL);
    assert_eq!(result.composition["hello"].sha, sha("hello-main"));
    assert_eq!(result.error, None);
    let phases: Vec<(&str, u64)> = result
        .phases
        .iter()
        .map(|(k, v)| (k.as_str(), *v))
        .collect();
    assert_eq!(
        phases,
        [
            ("apply", 7),
            ("build", 10),
            ("iac", 0),
            ("migrate", 2),
            ("probe", 0),
            ("resolve", 0)
        ]
    );
}

#[tokio::test]
async fn a_probe_with_the_wrong_body_keeps_the_staging_converging_until_it_holds() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.targets.answer(HELLO_PROBE, 200, "starting");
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
            .answer(HELLO_PROBE, 200, &format!("sha: {}", sha("hello-main")));
        h.advance(1);
    };
    let (result, ()) = tokio::join!(run, watch);
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
    assert_eq!(result.phases["probe"], 4);
    let calls = h.targets.calls.lock().unwrap();
    assert_eq!(calls.len(), 6);
    assert!(calls[..5].iter().all(|url| url == HELLO_PROBE));
    assert_eq!(calls[5], format!("{WEB_URL}/"));
}

#[tokio::test]
async fn a_probe_that_never_holds_fails_at_its_deadline() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.targets.answer(HELLO_PROBE, 503, "");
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
        error.message.contains(HELLO_PROBE) && error.message.contains("503"),
        "{}",
        error.message
    );
    assert_eq!(
        h.now().checked_sub(started.get().unwrap()).unwrap(),
        Duration::from_secs(30)
    );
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
    assert_eq!(
        h.now().checked_sub(started).unwrap(),
        Duration::from_secs(30)
    );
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
    for (step, message, cause) in [
        (
            "build",
            "buildx build failed",
            "Dockerfile:3: unknown instruction",
        ),
        (
            "apply",
            "tofu apply failed",
            "Error: port is already allocated",
        ),
    ] {
        let h = Harness::new();
        let fail = if step == "build" {
            &h.builder.fail
        } else {
            &h.iac.fail
        };
        *fail.lock().unwrap() = Some(cause.into());
        h.create("demo", json!({})).await.unwrap();
        h.converge().run("demo", 1).await.unwrap();
        let result = block(h.wait("demo", 1, 0).await.unwrap());
        assert_eq!(result.status, Status::Failed);
        let error = result.error.unwrap();
        assert_eq!(
            (error.step.as_str(), error.message.as_str()),
            (step, message)
        );
        assert!(error.excerpt.ends_with(cause), "{}", error.excerpt);
        assert_eq!(error.links.len(), 1);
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
    let start = h.now();
    let wait = async { h.wait("demo", 1, 900).await.unwrap() };
    let converge = async {
        h.clock.until_sleeping(1).await;
        h.converge().run("demo", 1).await.unwrap();
        h.advance(1);
    };
    let (result, ()) = tokio::join!(wait, converge);
    assert_eq!(block(result).status, Status::Ready);
    // 19s of two builds, the apply and the migration, then the next poll.
    assert_eq!(h.now().checked_sub(start).unwrap(), Duration::from_secs(20));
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
    assert_eq!(h.now().checked_sub(start).unwrap(), Duration::from_secs(3));
}

#[tokio::test]
async fn a_refused_create_writes_nothing_and_starts_nothing() {
    let h = Harness::new();
    h.create("taken", json!({})).await.unwrap();
    let before = h.store.records();
    for (name, overrides, code) in [
        ("Bad_Name", json!({}), "invalid_name"),
        ("x", json!({}), "invalid_name"),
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
        assert_eq!(h.store.records(), before, "{name}");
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
