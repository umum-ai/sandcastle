//! Receipts and request ids over MCP (PRD §6.1 "Request ids", §7.2
//! receipts, §7.4 admission, §10 a crash of serve): every create and destroy
//! is recorded before it is admitted, a retry with its request id answers
//! the first answer, and a receipt left `received` by a dead or dropped
//! request is admitted exactly once by serve's background work.

use crate::common;

use std::{collections::BTreeMap, future::Future};

use common::{Harness, call, last_event, sha};
use sandcastle_core::{ops::Sender, staging::Status};
use serde_json::{Value, json};

/// Asserts that `retry` answers `first` and changes nothing: no record
/// written (no seq, no TTL restart) and no execution started, also with the
/// clock moved on.
async fn replays(
    h: &Harness,
    retry: impl Future<Output = Result<Value, String>>,
    first: &Result<Value, String>,
) {
    let (records, starts) = (h.store.dump(), h.executor.starts());
    h.advance(10);
    assert_eq!(&retry.await, first);
    assert_eq!(h.store.dump(), records);
    assert_eq!(h.executor.starts(), starts);
}

fn handle(name: &str, seq: u64, id: &str) -> Value {
    json!({"name": name, "seq": seq, "request_id": id})
}

#[tokio::test]
async fn a_create_retried_answers_its_first_handle_whatever_happened_since() {
    let h = Harness::new();
    let overrides = || json!({"hello": "feature"});
    let first = h.create_with("r-1", "demo", overrides()).await;
    assert_eq!(first, Ok(handle("demo", 1, "r-1")));
    let retry = || h.create_with("r-1", "demo", overrides());
    // converging
    replays(&h, retry(), &first).await;
    // superseded by an update with other overrides, which gets ready
    let update = h.create("demo", json!({"web": "feature"})).await.unwrap();
    assert_eq!(update["seq"], 2);
    let ready = h.run("demo", 1).await;
    assert_eq!((ready.seq, ready.status), (2, Status::Ready));
    replays(&h, retry(), &first).await;
    let mut got = common::block(h.get("demo").await.unwrap());
    // the links are answered under the server's base URL
    for image in got.builds.values_mut() {
        image.link = image.link.strip_prefix(common::BASE).unwrap().into();
    }
    assert_eq!(got, ready);
    // failed
    *h.builder.fail.lock().unwrap() = Some("#1 ERROR boom".into());
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(h.run("demo", 3).await.status, Status::Failed);
    replays(&h, retry(), &first).await;
    // destroyed: the name is not created again
    *h.builder.fail.lock().unwrap() = None;
    h.destroyed("demo").await;
    replays(&h, retry(), &first).await;
    assert_eq!(h.list().await.unwrap(), json!({"stagings": []}));
    // created again
    h.create("demo", json!({})).await.unwrap();
    replays(&h, retry(), &first).await;
    assert_eq!(h.seq("demo").await, 5);
    assert_eq!(
        h.executor.starts(),
        [
            ("demo".into(), 1),
            ("demo".into(), 3),
            ("demo".into(), 4),
            ("demo".into(), 5)
        ]
    );
}

#[tokio::test]
async fn a_destroy_retried_answers_its_first_answer_also_after_the_name_is_created_again() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    let first = h.destroy_with("d-1", "demo").await;
    let converging = json!({"name": "demo", "seq": 2, "status": "converging", "request_id": "d-1"});
    assert_eq!(first, Ok(converging));
    replays(&h, h.destroy_with("d-1", "demo"), &first).await;
    assert_eq!(h.run("demo", 2).await.status, Status::Destroyed);
    replays(&h, h.destroy_with("d-1", "demo"), &first).await;
    // a destroy of the destroyed staging answers its handle
    let gone = h.destroy_with("d-2", "demo").await;
    let destroyed = json!({"name": "demo", "seq": 2, "status": "destroyed", "request_id": "d-2"});
    assert_eq!(gone, Ok(destroyed));
    // a destroy of an unknown name is refused
    let unknown = h.destroy_with("d-3", "other").await;
    assert_eq!(unknown, Err("not_found: no staging other".into()));

    // both names are created; every answer replays, and both stay live
    h.create("demo", json!({})).await.unwrap();
    h.create("other", json!({})).await.unwrap();
    replays(&h, h.destroy_with("d-1", "demo"), &first).await;
    replays(&h, h.destroy_with("d-2", "demo"), &gone).await;
    replays(&h, h.destroy_with("d-3", "other"), &unknown).await;
    let listed = h.list().await.unwrap();
    let live: Vec<(&str, u64)> = listed["stagings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["name"].as_str().unwrap(), s["seq"].as_u64().unwrap()))
        .collect();
    assert_eq!(live, [("demo", 3), ("other", 1)]);
}

#[tokio::test]
async fn a_request_id_used_for_another_command_is_refused_and_changes_nothing() {
    let h = Harness::new();
    h.create_with("r-1", "demo", json!({})).await.unwrap();
    h.destroy_with("d-1", "gone").await.unwrap_err();
    let (records, starts) = (h.store.dump(), h.executor.starts());
    for reused in [
        h.create_with("r-1", "other", json!({})).await,
        h.create_with("r-1", "demo", json!({"web": "feature"}))
            .await,
        h.destroy_with("r-1", "demo").await,
        h.destroy_with("d-1", "demo").await,
        h.create_with("d-1", "gone", json!({})).await,
    ] {
        let error = reused.unwrap_err();
        assert!(error.starts_with("request_id_reused: "), "{error}");
    }
    assert_eq!(h.store.dump(), records);
    assert_eq!(h.executor.starts(), starts);
}

#[tokio::test]
async fn a_malformed_request_id_is_refused_and_writes_nothing() {
    let h = Harness::new();
    let records = h.store.dump();
    for id in [
        "",
        &"a".repeat(129),
        ".a",
        "-a",
        "_a",
        "a/b",
        "a b",
        "../x",
        "é",
    ] {
        for refused in [
            h.create_with(id, "demo", json!({})).await,
            h.destroy_with(id, "demo").await,
        ] {
            let error = refused.unwrap_err();
            assert!(error.starts_with("invalid_request_id: "), "{id:?}: {error}");
        }
    }
    assert_eq!(h.store.dump(), records);
    assert_eq!(
        h.create_with(&"a".repeat(128), "demo", json!({}))
            .await
            .unwrap()["seq"],
        1
    );
}

#[tokio::test]
async fn a_refusal_at_admission_is_answered_again_when_another_verdict_is_possible() {
    let h = Harness::new();
    for name in ["aa", "bb", "cc"] {
        h.create(name, json!({})).await.unwrap();
    }
    let limit = h.create_with("r-limit", "dd", json!({})).await;
    assert!(
        limit.as_ref().unwrap_err().starts_with("staging_limit: "),
        "{limit:?}"
    );
    let topic = h
        .create_with("r-ref", "aa", json!({"hello": "topic"}))
        .await;
    assert!(
        topic.as_ref().unwrap_err().starts_with("unresolved_ref: "),
        "{topic:?}"
    );
    *h.github.down.lock().unwrap() = Some("connection reset".into());
    let github = h.create_with("r-gh", "ee", json!({})).await;
    assert_eq!(github, Err("github: demo/hello: connection reset".into()));
    *h.github.down.lock().unwrap() = None;
    let name = h.create_with("r-name", "Bad", json!({})).await;
    assert!(
        name.as_ref().unwrap_err().starts_with("invalid_name: "),
        "{name:?}"
    );
    let service = h.create_with("r-svc", "aa", json!({"nope": "main"})).await;
    assert!(
        service
            .as_ref()
            .unwrap_err()
            .starts_with("unknown_service: "),
        "{service:?}"
    );

    // a slot is free and the ref resolves now: each answers its refusal
    h.destroy("aa").await.unwrap();
    h.run("aa", 1).await;
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    replays(&h, h.create_with("r-limit", "dd", json!({})), &limit).await;
    replays(
        &h,
        h.create_with("r-ref", "aa", json!({"hello": "topic"})),
        &topic,
    )
    .await;
    replays(&h, h.create_with("r-gh", "ee", json!({})), &github).await;
    replays(&h, h.create_with("r-name", "Bad", json!({})), &name).await;
    replays(
        &h,
        h.create_with("r-svc", "aa", json!({"nope": "main"})),
        &service,
    )
    .await;
    assert!(!h.store.dump().contains_key("journal/dd"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_receipt_is_written_before_admission_and_a_server_made_id_replays() {
    let h = Harness::new();
    let release = h.store.hold(|key, _| key == "journal/demo");
    let router = h.router.clone();
    let arguments = json!({"name": "demo", "overrides": {"web": "feature"}, "request_id": "r-1"});
    let create = tokio::spawn(async move { call(router, "create_staging", arguments).await });
    h.store.entered.notified().await;
    let command = json!({"op": "up", "name": "demo", "overrides": {"web": "feature"}, "basis": null, "pull": false});
    let received = json!({
        "actor": "demo-agent",
        "surface": "mcp",
        "command": command,
        "issued_at": "2027-01-15T08:00:00Z",
        "state": "received",
        "answer": null,
        "admitter": h.ops.me,
    });
    assert_eq!(h.receipt("r-1"), received);
    release.send(()).unwrap();
    assert_eq!(create.await.unwrap(), Ok(handle("demo", 1, "r-1")));
    let mut admitted = received.clone();
    admitted["state"] = json!("admitted");
    admitted["answer"] = json!({"handle": {"name": "demo", "seq": 1, "status": "converging"}});
    assert_eq!(h.receipt("r-1"), admitted);

    let refused = h.create_with("r-2", "Bad", json!({})).await.unwrap_err();
    let receipt = h.receipt("r-2");
    assert_eq!(receipt["state"], "rejected");
    let (code, message) = refused.split_once(": ").unwrap();
    assert_eq!(
        receipt["answer"],
        json!({"refusal": {"code": code, "message": message}})
    );

    // without a request id the server makes one and answers it
    let made = h.destroy("demo").await;
    let id = made.as_ref().unwrap()["request_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(h.receipt(&id)["command"]["op"], "down");
    replays(&h, h.destroy_with(&id, "demo"), &made).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_and_a_tick_meeting_an_admission_in_progress_answer_its_verdict() {
    let h = Harness::new();
    h.serve_background();
    h.clock.until_sleeping(1).await;
    for name in ["aa", "bb", "cc"] {
        h.create(name, json!({})).await.unwrap();
    }
    // dd is refused and held before its verdict is written
    let release = h.store.hold(|key, value| {
        key == "receipts/r-dd" && String::from_utf8_lossy(value).contains("rejected")
    });
    let arguments = json!({"name": "dd", "request_id": "r-dd"});
    let router = h.router.clone();
    let first = tokio::spawn(call(router, "create_staging", arguments.clone()));
    h.store.entered.notified().await;
    // meanwhile a slot frees: a new verdict would admit dd
    h.destroy("aa").await.unwrap();
    h.run("aa", 1).await;
    let retry = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.tick().await;
    release.send(()).unwrap();

    let first = first.await.unwrap();
    assert!(
        first.as_ref().unwrap_err().starts_with("staging_limit: "),
        "{first:?}"
    );
    assert_eq!(retry.await.unwrap(), first);
    h.tick().await;
    assert_eq!(h.receipt("r-dd")["state"], "rejected");
    assert!(!h.store.dump().contains_key("journal/dd"));
    assert_eq!(h.executor.starts().len(), 3);
}

#[tokio::test]
async fn a_request_dropped_before_its_admission_is_admitted_once_by_the_tick() {
    let h = Harness::new();
    h.serve_background();
    h.clock.until_sleeping(1).await;
    let resolve = h.gates.hold("resolve", "demo/hello");
    let ops = h.ops.clone();
    let request = tokio::spawn(async move {
        let sender = Sender {
            actor: "demo-agent",
            surface: "mcp",
            request_id: Some("r-1"),
            basis: None,
        };
        ops.create(&sender, Some("demo"), &BTreeMap::new()).await
    });
    h.gates.entered.notified().await;
    // the client is gone: its request ends between receipt and admission
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    drop(resolve);
    assert_eq!(h.receipt("r-1")["state"], "received");
    assert_eq!(h.executor.starts(), [] as [(std::string::String, u64); 0]);

    h.tick().await;
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    let first = Ok(handle("demo", 1, "r-1"));
    replays(&h, h.create_with("r-1", "demo", json!({})), &first).await;
}

/// A serve dies between the receipt of a create and its journal write; a
/// new serve admits it once, at its start or on its next tick.
async fn a_command_received_by_a_dead_serve_is_admitted_once(on_tick: bool) {
    let mut h = Harness::new();
    let dying = h.router.clone();
    if on_tick {
        h.restart();
        h.serve_background();
        h.clock.until_sleeping(1).await;
    }
    let discard = h.store.hold(|key, _| key == "journal/demo");
    let arguments = json!({"name": "demo", "request_id": "r-1"});
    let request = tokio::spawn(call(dying, "create_staging", arguments));
    h.store.entered.notified().await;
    drop(discard);
    let lost = request.await.unwrap().unwrap_err();
    assert!(lost.starts_with("internal: "), "{lost}");
    assert_eq!(h.receipt("r-1")["state"], "received");
    assert!(!h.store.dump().contains_key("journal/demo"));
    if on_tick {
        h.tick().await;
    } else {
        h.restart();
        h.serve_background();
        h.clock.until_sleeping(1).await;
    }

    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
    assert_eq!(h.receipt("r-1")["state"], "admitted");
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    let first = Ok(handle("demo", 1, "r-1"));
    replays(&h, h.create_with("r-1", "demo", json!({})), &first).await;
    h.tick().await;
    assert_eq!(h.executor.starts(), [("demo".into(), 1)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_received_by_a_dead_serve_is_admitted_once_at_the_start_of_the_next() {
    a_command_received_by_a_dead_serve_is_admitted_once(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_received_by_a_dead_serve_is_admitted_once_on_a_tick_of_the_next() {
    a_command_received_by_a_dead_serve_is_admitted_once(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_whose_journal_write_landed_is_recognized_without_a_resolve() {
    let mut h = Harness::new();
    h.github
        .set_branch("demo/hello", "topic", &sha("hello-topic"));
    // seq 1 is in the journal; the receipt's update never lands
    let discard = h.store.hold(|key, value| {
        key == "receipts/r-1" && String::from_utf8_lossy(value).contains("admitted")
    });
    let arguments = json!({"name": "demo", "overrides": {"hello": "topic"}, "request_id": "r-1"});
    let request = tokio::spawn(call(h.router.clone(), "create_staging", arguments));
    h.store.entered.notified().await;
    drop(discard);
    assert!(
        request
            .await
            .unwrap()
            .unwrap_err()
            .starts_with("internal: ")
    );
    h.restart();
    // a newer command advances the name, and seq 1's ref is gone
    let update = h
        .create_with("r-2", "demo", json!({"web": "feature"}))
        .await;
    assert_eq!(update, Ok(handle("demo", 2, "r-2")));
    h.github.remove_branch("demo/hello", "topic");
    let (latest, records) = (h.get("demo").await.unwrap(), h.store.records());

    h.serve_background();
    h.clock.until_sleeping(1).await;
    let receipt = h.receipt("r-1");
    // seq 2 superseded seq 1 before its receipt was settled
    assert_eq!(receipt["state"], "superseded");
    assert_eq!(
        receipt["answer"],
        json!({"handle": {"name": "demo", "seq": 1, "status": "converging"}})
    );
    assert_eq!(h.get("demo").await.unwrap(), latest);
    assert_eq!(h.store.records(), records);
    let first = Ok(handle("demo", 1, "r-1"));
    let retry = h.create_with("r-1", "demo", json!({"hello": "topic"}));
    replays(&h, retry, &first).await;
    // seq 1 was never launched: the latest seq got exactly one first start
    // (at its admission), and neither the retry nor the pass started another
    assert_eq!(h.executor.starts(), [("demo".into(), 2)]);
    let result = h.run("demo", 2).await;
    assert_eq!((result.seq, result.status), (2, Status::Ready));
    let logs = h.logs("demo", 2).await.unwrap();
    let starts: Vec<_> = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "execution_started")
        .map(|e| e["start"].clone())
        .collect();
    assert_eq!(starts, [json!(1)]);
    // seq 1, overtaken before any launch, ends its log as superseded
    let last = last_event(&h, "demo", 1).await;
    assert_eq!(
        (&last["event"], &last["by"]),
        (&json!("superseded"), &json!(2))
    );
}

/// PRD §7.4: the admission of a newer create marks the older pending
/// receipt superseded, before and after an execution claims it; a retry
/// still answers its first handle.
#[tokio::test]
async fn a_newer_create_marks_the_older_receipt_superseded_keeping_its_answer() {
    use sandcastle_core::receipts::{self, State};
    let h = Harness::new();
    let state = |id| receipts::read(&*h.store, id).unwrap().unwrap().1.state;
    let first = h.create_with("r-1", "demo", json!({})).await;
    assert_eq!(state("r-1"), State::Admitted);
    let second = h
        .create_with("r-2", "demo", json!({"web": "feature"}))
        .await;
    assert_eq!(second, Ok(handle("demo", 2, "r-2")));
    assert_eq!(state("r-1"), State::Superseded);
    assert_eq!(state("r-2"), State::Admitted);
    replays(&h, h.create_with("r-1", "demo", json!({})), &first).await;

    // an execution converging seq 2 meets seq 3 after its apply
    let release = h.gates.hold("apply", "demo");
    let converge = h.converge();
    let run = converge.run("demo", 1);
    let third = async {
        h.gates.entered.notified().await;
        let third = h
            .create_with("r-3", "demo", json!({"hello": "feature"}))
            .await;
        assert_eq!(third, Ok(handle("demo", 3, "r-3")));
        release.send(()).unwrap();
    };
    let (result, ()) = tokio::join!(run, third);
    assert_eq!(result.unwrap().seq, 3);
    assert_eq!(
        (state("r-2"), state("r-3")),
        (State::Superseded, State::Admitted)
    );
}
