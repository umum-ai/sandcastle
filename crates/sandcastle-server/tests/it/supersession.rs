//! Update and supersession over MCP (PRD §6.1, §7.3): a create on a live name
//! or a destroy of a converging staging is admitted at the next seq; the
//! latest admitted command wins; a staging has one execution at a time, which
//! reads the journal between steps and ends an older seq as superseded.
//! Executions are driven step by step through the seq the Executor double
//! was given.

use crate::common;

use std::time::Duration;

use common::{Harness, INTERVAL, TTL, block, last_event, sha, ticks_until};
use sandcastle_core::{
    providers::Prober,
    staging::{Status, rfc3339},
};
use serde_json::{Value, json};

/// Asserts that `wait_staging` answers the superseded seq at once as a
/// result, not an error, naming the seq after it and nothing of a later
/// seq, and that its events log ends with its supersession.
async fn superseded(h: &Harness, name: &str, seq: u64) {
    let start = h.now();
    let result = h.wait(name, seq, 900).await.unwrap();
    assert_eq!(
        result,
        json!({
            "version": "sandcastle-result/v1",
            "name": name,
            "seq": seq,
            "status": "superseded",
            "superseded_by": seq + 1,
            "basis": null,
            "composition": {},
            "urls": {},
            "phases": {},
            "builds": {},
            "error": null,
            "approval": null,
            "attention": null,
            "expires_at": "",
        })
    );
    assert_eq!(h.now(), start);
    let last = last_event(h, name, seq).await;
    assert_eq!(last["event"], "superseded", "{last}");
    assert_eq!(last["by"], seq + 1);
}

/// The steps started in a seq's log, `migrate` with its job left out.
async fn started(h: &Harness, name: &str, seq: u64) -> Vec<String> {
    let logs = h.logs(name, seq).await.unwrap();
    logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "started")
        .map(|e| e["step"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn create_on_a_live_name_updates_it_at_the_next_seq_resolved_again_with_a_fresh_expiry() {
    let h = Harness::new();
    let first = h.ready("demo", json!({"web": "feature"})).await;
    h.github
        .set_branch("demo/hello", "main", &sha("hello-main-2"));
    h.advance(50);
    let created = h.now().as_secs();

    let handle = h.create("demo", json!({"hello": "feature"})).await.unwrap();
    assert_eq!(
        (&handle["name"], &handle["seq"]),
        (&json!("demo"), &json!(2))
    );
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 2)]
    );
    let update = block(h.get("demo").await.unwrap());
    assert_eq!((update.seq, update.status), (2, Status::Converging));
    // overrides, else the default branch, resolved again
    assert_eq!(update.composition["hello"].requested, "feature");
    assert_eq!(update.composition["hello"].sha, sha("hello-feature"));
    assert_eq!(update.composition["web"].requested, "main");
    assert_eq!(update.composition["web"].sha, sha("web-main"));
    assert_eq!(
        update.expires_at,
        rfc3339(Duration::from_secs(created + TTL))
    );
    assert_ne!(update.expires_at, first.expires_at);
    // what is deployed stays shown until the update replaces it
    assert_eq!(update.urls, first.urls);

    let result = h.run("demo", 2).await;
    assert_eq!((result.seq, result.status), (2, Status::Ready));
    assert_eq!(result.composition, update.composition);
    // the first seq ended ready and stays readable
    assert_eq!(last_event(&h, "demo", 1).await["status"], "ready");
    let error = h.wait("demo", 1, 0).await.unwrap_err();
    assert!(error.starts_with("not_found: "), "{error}");
}

#[tokio::test]
async fn a_newer_command_during_an_apply_or_a_migration_is_seen_only_after_that_step() {
    for step in ["apply", "migrate"] {
        let h = Harness::new();
        h.create("demo", json!({})).await.unwrap();
        let release = h.gates.hold(step, "demo");
        let converge = h.converge();
        let run = converge.run("demo", 1);
        let update = async {
            h.gates.entered.notified().await;
            let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
            assert_eq!(handle["seq"], 2);
            // the step in flight goes on: seq 1 is not ended yet
            assert_eq!(started(&h, "demo", 1).await.last().unwrap(), step);
            let last = if step == "apply" {
                "apply_bundle"
            } else {
                "started"
            };
            assert_eq!(last_event(&h, "demo", 1).await["event"], last);
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(run, update);
        let result = result.unwrap();
        assert_eq!((result.seq, result.status), (2, Status::Ready), "{step}");
        assert_eq!(result.composition["web"].requested, "feature");
        assert_eq!(h.executor.starts(), [("demo".into(), 1)], "{step}");

        superseded(&h, "demo", 1).await;
        let logs = h.logs("demo", 1).await.unwrap();
        let events = logs["events"].as_array().unwrap();
        // the step ended whole before the supersession, and nothing after it ran
        let end = &events[events.len() - 2];
        assert_eq!(
            (end["event"].as_str(), end["step"].as_str()),
            (Some("ended"), Some(step))
        );
        assert!(!started(&h, "demo", 1).await.contains(&"probe".into()));
        // the newest converged from the top
        assert_eq!(
            started(&h, "demo", 2).await,
            ["resolve", "build", "iac", "apply", "migrate", "probe"]
        );
        let runs = usize::from(step != "apply");
        assert_eq!(h.jobs.jobs().len(), runs + 1, "{step}");
        assert_eq!(h.iac.applies.lock().unwrap().len(), 2, "{step}");
    }
}

#[tokio::test]
async fn three_quick_commands_end_with_the_last_composition_and_one_execution() {
    let h = Harness::new();
    let mut seqs = Vec::new();
    for overrides in [
        json!({}),
        json!({"web": "feature"}),
        json!({"hello": "feature", "web": "feature"}),
    ] {
        let handle = h.create("demo", overrides).await.unwrap();
        seqs.push(handle["seq"].as_u64().unwrap());
    }
    assert_eq!(seqs, [1, 2, 3]);
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);

    let result = h.run("demo", 1).await;
    assert_eq!((result.seq, result.status), (3, Status::Ready));
    for svc in ["hello", "web"] {
        assert_eq!(result.composition[svc].sha, sha(&format!("{svc}-feature")));
        let page = h.targets.get(&result.urls[svc]).await.unwrap();
        assert!(page.body.contains(&sha(&format!("{svc}-feature"))));
    }
    // only the last composition was built
    let builds = h.builder.builds.lock().unwrap().clone();
    let greetings: Vec<_> = builds.iter().map(|b| b.greeting.as_str()).collect();
    assert_eq!(greetings, ["hello from feature\n", "web from feature\n"]);
    assert!(
        builds
            .iter()
            .all(|b| b.request.context.starts_with(h.work().join("demo/3")))
    );
    assert_eq!(h.executor.starts().len(), 1);
    superseded(&h, "demo", 1).await;
    superseded(&h, "demo", 2).await;
    // a seq that never ran: its admission, then its supersession
    assert_eq!(started(&h, "demo", 2).await, ["resolve"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_admitted_between_the_last_read_and_the_terminal_write_still_converges() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    // The execution's write of `ready` is held after its last read.
    let release = h.store.hold(|key, value| {
        let value: Value = serde_json::from_slice(value).unwrap_or_default();
        key == "journal/demo" && value["result"]["status"] == "ready"
    });
    let converge = h.converge();
    let run = tokio::spawn(async move { converge.run("demo", 1).await });
    h.store.entered.notified().await;
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(handle["seq"], 2);
    release.send(()).unwrap();

    let result = run.await.unwrap().unwrap();
    assert_eq!((result.seq, result.status), (2, Status::Ready));
    assert_eq!(result.composition["web"].requested, "feature");
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
    superseded(&h, "demo", 1).await;
    // seq 1 had probed: its whole run is in its log, then its supersession
    assert_eq!(started(&h, "demo", 1).await.last().unwrap(), "probe");
}

#[tokio::test]
async fn a_command_admitted_while_the_first_launch_is_pending_reaches_ready() {
    for fails in [false, true] {
        let h = Harness::new();
        let release = h.executor.hold("demo", 1);
        let first = h.create("demo", json!({}));
        let second = async {
            h.executor.held.notified().await;
            let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
            assert_eq!(handle["seq"], 2);
            let outcome = if fails {
                Err("fork: resource temporarily unavailable".to_owned())
            } else {
                Ok(())
            };
            release.send(outcome).unwrap();
        };
        let (first, ()) = tokio::join!(first, second);
        assert_eq!(first.unwrap()["seq"], 1);

        let launched = if fails {
            // the failed launch handed the mark to the newest seq
            assert_eq!(
                h.executor.starts(),
                [("demo".into(), 1), ("demo".into(), 2)]
            );
            assert!(h.converge_as("exec-1").run("demo", 1).await.is_err());
            2
        } else {
            assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
            1
        };
        let result = h.run("demo", launched).await;
        assert_eq!((result.seq, result.status), (2, Status::Ready), "{fails}");
        assert_eq!(result.composition["web"].requested, "feature");
        superseded(&h, "demo", 1).await;
        if fails {
            assert_eq!(started(&h, "demo", 1).await, ["resolve", "start"]);
        }
    }
}

#[tokio::test]
async fn after_a_failed_launch_of_an_update_the_next_command_starts_an_execution() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    *h.executor.fail.lock().unwrap() = Some("no such file: sandcastle".into());
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let failed = block(h.get("demo").await.unwrap());
    assert_eq!((failed.seq, failed.status), (2, Status::Failed));
    assert_eq!(failed.error.unwrap().step, "start");
    *h.executor.fail.lock().unwrap() = None;

    h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 3)]
    );
    let result = h.run("demo", 3).await;
    assert_eq!((result.seq, result.status), (3, Status::Ready));
}

#[tokio::test]
async fn a_destroy_during_an_update_destroys_the_first_deployment_and_the_update_s() {
    // held in the update's build, and after the update's apply
    for step in ["build", "migrate"] {
        let h = Harness::new();
        let first = h.ready("demo", json!({})).await;
        let state = h.data.path().join("state/demo.tfstate");
        h.create("demo", json!({"hello": "feature", "web": "feature"}))
            .await
            .unwrap();
        let release = h.gates.hold(step, "demo");
        let converge = h.converge();
        let run = converge.run("demo", 2);
        let destroy = async {
            h.gates.entered.notified().await;
            let handle = h.destroy("demo").await.unwrap();
            assert_eq!(
                common::without_id(handle),
                json!({"name": "demo", "seq": 3, "status": "converging"})
            );
            release.send(()).unwrap();
        };
        let (result, ()) = tokio::join!(run, destroy);
        let result = result.unwrap();
        assert_eq!(
            (result.seq, result.status),
            (3, Status::Destroyed),
            "{step}"
        );
        assert_eq!(h.executor.starts().len(), 2);
        superseded(&h, "demo", 2).await;

        let applies = h.iac.applies.lock().unwrap().clone();
        let destroys = h.iac.destroys.lock().unwrap().clone();
        assert_eq!(destroys.len(), 1);
        // the destroy runs from what was applied last: the update's once it applied
        let last = applies.last().unwrap();
        assert_eq!(applies.len(), if step == "build" { 1 } else { 2 });
        assert_eq!(destroys[0].request.inputs, last.request.inputs);
        assert!(h.docker.all().is_empty(), "{step}: {:?}", h.docker.all());
        assert!(!state.exists());
        for url in first.urls.values() {
            assert!(h.targets.get(url).await.is_err(), "{step}: {url}");
        }
    }
}

#[tokio::test]
async fn a_create_during_a_down_ends_ready_with_a_fresh_expiry_and_expires_once_again() {
    for from_expiry in [false, true] {
        let h = Harness::new();
        let _expiry = h.serve_background();
        let expires = h.now().as_secs() + TTL;
        h.ready("demo", json!({})).await;
        if from_expiry {
            ticks_until(&h, expires, "demo", 1).await;
        } else {
            h.destroy("demo").await.unwrap();
        }
        assert_eq!(
            h.executor.starts(),
            [("demo".into(), 1), ("demo".into(), 2)]
        );
        let release = h.gates.hold("destroy", "demo");
        let converge = h.converge();
        let run = converge.run("demo", 2);
        let created = async {
            h.gates.entered.notified().await;
            let created = h.now().as_secs();
            let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
            assert_eq!(handle["seq"], 3);
            release.send(()).unwrap();
            created
        };
        let (result, created) = tokio::join!(run, created);
        let result = result.unwrap();
        assert_eq!(
            (result.seq, result.status),
            (3, Status::Ready),
            "{from_expiry}"
        );
        assert_eq!(
            result.expires_at,
            rfc3339(Duration::from_secs(created + TTL))
        );
        assert_eq!(h.executor.starts().len(), 2);
        superseded(&h, "demo", 2).await;
        // the down ran its destroy whole, and never wrote destroyed
        assert_eq!(started(&h, "demo", 2).await, ["destroy", "iac"]);
        assert_eq!(h.docker.labelled("demo", "test").len(), 3);

        // the update's create arms expiry again: exactly one down at its expires_at
        ticks_until(&h, created + TTL, "demo", 3).await;
        assert_eq!(h.executor.starts().len(), 3);
        assert_eq!(h.run("demo", 4).await.status, Status::Destroyed);
        for _ in 0..3 {
            h.tick().await;
        }
        assert_eq!(h.executor.starts().len(), 3);
    }
}

#[tokio::test]
async fn expiry_of_an_updated_staging_counts_from_its_latest_create() {
    let h = Harness::new();
    let _expiry = h.serve_background();
    h.ready("demo", json!({})).await;
    h.clock.until_sleeping(1).await;
    h.advance(INTERVAL);
    h.clock.until_sleeping(1).await;
    let updated = h.now().as_secs();
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    h.run("demo", 2).await;
    // past the first create's expires_at, the update stays ready
    ticks_until(&h, updated + TTL, "demo", 2).await;
    assert_eq!(
        h.executor.starts(),
        [("demo".into(), 1), ("demo".into(), 2), ("demo".into(), 3)]
    );
    let result = h.run("demo", 3).await;
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    assert_eq!(h.docker.all(), [] as [common::Container; 0]);
}

#[tokio::test]
async fn a_destroy_during_an_update_whose_new_stack_fails_init_destroys_the_first_deployment() {
    let h = Harness::new();
    let first = h.ready("demo", json!({})).await;
    let state = h.data.path().join("state/demo.tfstate");
    // the update applies a new stack revision whose configuration is invalid
    let broken = sha("infra-broken");
    h.github.set_branch("demo/infra", "main", &broken);
    h.trust_stack(&broken);
    *h.iac.invalid.lock().unwrap() = Some(broken);
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    let release = h.gates.hold("apply", "demo");
    let converge = h.converge();
    let run = converge.run("demo", 2);
    let destroy = async {
        h.gates.entered.notified().await;
        assert_eq!(h.destroy("demo").await.unwrap()["seq"], 3);
        release.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(run, destroy);
    let result = result.unwrap();
    assert_eq!((result.seq, result.status), (3, Status::Destroyed));
    superseded(&h, "demo", 2).await;

    // the update's bundle fails init, the first one destroys what it applied
    let applies = h.iac.applies.lock().unwrap().clone();
    let destroys = h.iac.destroys.lock().unwrap().clone();
    assert_eq!(destroys.len(), 2);
    assert_eq!(destroys[0].module, applies[1].module);
    assert_eq!(destroys[1].module, applies[0].module);
    assert_eq!(destroys[1].request.inputs, applies[0].request.inputs);
    assert!(h.docker.all().is_empty(), "{:?}", h.docker.all());
    assert!(!state.exists());
    for url in first.urls.values() {
        assert!(h.targets.get(url).await.is_err(), "{url}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_resolve_write_stays_before_the_supersession_in_the_log() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let release_build = h.gates.hold("build", "demo");
    let converge = h.converge();
    let run = converge.run("demo", 1);
    let drive = async {
        h.gates.entered.notified().await;
        // seq 2 is admitted and its resolve events are held at their write
        let release = h.store.hold(|key, _| key == "events/demo/2");
        let router = h.router.clone();
        let second = tokio::spawn(async move {
            common::call(router, "create_staging", json!({"name": "demo"})).await
        });
        h.store.entered.notified().await;
        let third = h.create("demo", json!({"web": "feature"})).await.unwrap();
        assert_eq!(third["seq"], 3);
        release_build.send(()).unwrap();
        (release, second)
    };
    let (result, (release, second)) = tokio::join!(run, drive);
    let result = result.unwrap();
    assert_eq!((result.seq, result.status), (3, Status::Ready));
    release.send(()).unwrap();
    assert_eq!(second.await.unwrap().unwrap()["seq"], 2);

    superseded(&h, "demo", 2).await;
    let logs = h.logs("demo", 2).await.unwrap();
    let events: Vec<&str> = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .collect();
    assert_eq!(events, ["started", "ended", "superseded"]);
    assert_eq!(logs["events"][0]["step"], "resolve");
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
}
