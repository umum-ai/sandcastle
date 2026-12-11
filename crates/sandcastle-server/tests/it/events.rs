//! The events log of each run and `get_staging_logs` (PRD §6.1 `logs`, §6.6,
//! §7.2 `events/<name>/<seq>`): written from admission on, continued by the
//! run, bounded, kept after a destroy.

use crate::common;

use common::{HELLO_PROBE, Harness, block};
use sandcastle_core::staging::Status;
use serde_json::{Value, json};

/// Each event as `<event> <step>` (`failed <step>`, `finished <status>`,
/// `execution_started <start>`, `image <service>`).
fn steps(logs: &Value) -> Vec<String> {
    logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let what = e["event"].as_str().unwrap();
            let of = e["step"]
                .as_str()
                .or_else(|| e["status"].as_str())
                .or_else(|| e["service"].as_str())
                .map(str::to_owned);
            let of = of.or_else(|| e["start"].as_u64().map(|n| n.to_string()));
            format!("{what} {}", of.unwrap_or_default())
                .trim_end()
                .to_owned()
        })
        .collect()
}

/// `duration_ms` of each ended step, in order.
fn durations(logs: &Value) -> Vec<(String, u64)> {
    logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "ended")
        .map(|e| {
            let ms = e["duration_ms"].as_u64().unwrap();
            (e["step"].as_str().unwrap().to_owned(), ms)
        })
        .collect()
}

/// The steps' events (a build with the image of each service), the launch
/// of start 1 after the resolve (admission's) or first.
fn up(steps: &[&str]) -> Vec<String> {
    let mut events: Vec<String> = steps
        .iter()
        .flat_map(|s| match *s {
            "build" => vec![
                "started build".into(),
                "image hello".into(),
                "image web".into(),
                "ended build".into(),
            ],
            // the apply and the destroy name the bundle they run; the
            // destroy's binary is resolved for that bundle, within it
            "apply" => vec![
                "started apply".into(),
                "apply_bundle".into(),
                "ended apply".into(),
            ],
            "destroy" => vec![
                "started destroy".into(),
                "started iac".into(),
                "ended iac".into(),
                "destroy_bundle".into(),
                "ended destroy".into(),
            ],
            s => vec![format!("started {s}"), format!("ended {s}")],
        })
        .collect();
    let launch = usize::from(steps.first() == Some(&"resolve")) * 2;
    events.insert(launch, "execution_started 1".into());
    events
}

#[tokio::test]
async fn create_records_the_resolve_step_and_the_run_continues_the_same_log() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let admitted = h.logs("demo", 1).await.unwrap();
    assert_eq!(admitted["name"], "demo");
    assert_eq!(admitted["seq"], 1);
    assert_eq!(steps(&admitted), up(&["resolve"]));
    assert_eq!(durations(&admitted), [("resolve".into(), 0)]);
    assert_eq!(admitted["events"][0]["at"], "2027-01-15T08:00:00Z");

    h.run("demo", 1).await;
    let logs = h.logs("demo", 1).await.unwrap();
    assert_eq!(
        logs["events"].as_array().unwrap()[..3],
        admitted["events"].as_array().unwrap()[..]
    );
    let mut expected = up(&["resolve", "build", "iac", "apply", "migrate", "probe"]);
    expected.push("finished ready".into());
    assert_eq!(steps(&logs), expected);
    assert_eq!(
        durations(&logs),
        [
            ("resolve".into(), 0),
            ("build".into(), 10_000),
            ("iac".into(), 0),
            ("apply".into(), 7_000),
            ("migrate".into(), 2_000),
            ("probe".into(), 0),
        ]
    );
    // each tool step links its runs: two builds, the apply, the job, two probes
    let links: Vec<usize> = logs["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event"] == "ended")
        .map(|e| e["links"].as_array().unwrap().len())
        .collect();
    assert_eq!(links, [0, 2, 0, 1, 1, 2]);
}

#[tokio::test]
async fn a_failed_run_logs_its_failure_with_excerpt_and_links() {
    let h = Harness::new();
    *h.iac.fail.lock().unwrap() = Some("Error: port is already allocated".into());
    h.create("demo", json!({})).await.unwrap();
    h.run("demo", 1).await;
    let logs = h.logs("demo", 1).await.unwrap();
    let mut expected = up(&["resolve", "build", "iac", "apply"]);
    expected.extend(["failed apply".into(), "finished failed".into()]);
    assert_eq!(steps(&logs), expected);
    let failed = &logs["events"][12];
    let result = block(h.get("demo").await.unwrap());
    let error = result.error.unwrap();
    assert_eq!(failed["message"], error.message);
    assert_eq!(failed["excerpt"], error.excerpt);
    assert_eq!(failed["links"], json!(error.links));
    // the failing run's link is on the step's end too
    assert_eq!(logs["events"][11]["links"], json!(error.links));
}

#[tokio::test]
async fn a_seq_whose_execution_fails_to_start_logs_that_failure() {
    let h = Harness::new();
    *h.executor.fail.lock().unwrap() = Some("no such file: sandcastle".into());
    h.create("demo", json!({})).await.unwrap();
    let logs = h.logs("demo", 1).await.unwrap();
    // a launch that failed is no start of an execution
    let mut expected = up(&["resolve", "start"]);
    expected.retain(|e| e != "execution_started 1");
    expected.extend(["failed start".into(), "finished failed".into()]);
    assert_eq!(steps(&logs), expected);
    assert!(logs["events"][3]["duration_ms"].is_u64(), "{logs}");
    assert_eq!(logs["events"][4]["message"], "no such file: sandcastle");
}

#[tokio::test]
async fn a_run_in_progress_shows_the_steps_so_far() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    h.targets.answer(HELLO_PROBE, 200, "starting");
    let converge = h.converge();
    let run = async { converge.run("demo", 1).await.unwrap() };
    let watch = async {
        h.clock.until_sleeping(1).await;
        let logs = h.logs("demo", 1).await.unwrap();
        let mut expected = up(&["resolve", "build", "iac", "apply", "migrate"]);
        expected.push("started probe".into());
        assert_eq!(steps(&logs), expected);
        h.targets.answer(
            HELLO_PROBE,
            200,
            &format!("sha: {}", common::sha("hello-main")),
        );
        h.advance(1);
    };
    let (result, ()) = tokio::join!(run, watch);
    assert_eq!(result.status, Status::Ready);
}

#[tokio::test]
async fn a_destroy_run_is_read_after_the_destroy_and_the_up_seq_stays() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    let handle = h.destroy("demo").await.unwrap();
    assert_eq!(handle["seq"], 2);
    h.advance(3);
    h.run("demo", 2).await;
    let logs = h.logs("demo", 2).await.unwrap();
    let mut expected = up(&["destroy"]);
    expected.push("finished destroyed".into());
    assert_eq!(steps(&logs), expected);
    assert_eq!(logs["events"][5]["links"].as_array().unwrap().len(), 1);
    let first = h.logs("demo", 1).await.unwrap();
    assert_eq!(steps(&first).last().unwrap(), "finished ready");
}

#[tokio::test]
async fn an_unknown_name_and_an_unknown_seq_get_distinct_errors() {
    let h = Harness::new();
    h.create("demo", json!({})).await.unwrap();
    let name = h.logs("nope", 1).await.unwrap_err();
    assert_eq!(name, "not_found: no staging nope");
    for seq in [0, 2] {
        let error = h.logs("demo", seq).await.unwrap_err();
        assert_eq!(
            error,
            format!("not_found: staging demo has no seq {seq}; its seqs are 1 to 1")
        );
    }
}

#[tokio::test]
async fn a_long_migrate_list_stays_within_the_bound_and_keeps_its_failure_and_end() {
    let h = Harness::new();
    let jobs: Vec<String> = (0..60)
        .map(|i| format!("{i:02}_{}", "m".repeat(3000)))
        .collect();
    *h.iac.jobs.lock().unwrap() = jobs.clone();
    let last = format!("sandcastle_test_demo_{}", jobs[59]);
    h.jobs
        .outputs
        .lock()
        .unwrap()
        .insert(last.clone(), (1, "ERROR: the last job failed\n".into()));
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(h.run("demo", 1).await.status, Status::Failed);
    assert_eq!(h.jobs.jobs().len(), 60);

    let record = h.store.dump()["events/demo/1"].value.len();
    assert!(record <= 256 * 1024, "{record}");
    let logs = h.logs("demo", 1).await.unwrap();
    let events = logs["events"].as_array().unwrap();
    assert_eq!(steps(&logs)[..2], ["started resolve", "truncated"]);
    assert!(events[1]["dropped"].as_u64().unwrap() > 0);
    let n = events.len();
    assert_eq!(
        steps(&logs)[n - 4..],
        [
            "started migrate",
            "ended migrate",
            "failed migrate",
            "finished failed"
        ]
    );
    assert_eq!(events[n - 3]["job"], last);
    assert_eq!(events[n - 2]["excerpt"], "ERROR: the last job failed");
}
