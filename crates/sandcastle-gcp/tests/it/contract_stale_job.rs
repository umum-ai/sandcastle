//! What the contract suite's point `contract_stale_job_delete` says of each
//! answer Google may give (`examples/contract/stale_job.rs`), on a double of
//! its own that gives them: the real project gives one. The pauses pass on
//! tokio's paused time.

use super::contract::{api, cleanup};
#[path = "../../examples/contract/jobs.rs"]
mod jobs;
#[path = "../../examples/contract/stale_job.rs"]
mod stale_job;
#[path = "../../examples/contract/verdict.rs"]
mod verdict;

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{Method, StatusCode, Uri},
};
use sandcastle_core::clock::ManualClock;
use sandcastle_gcp::credentials::Credentials;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::Instant;

use api::{Api, Bases};
use cleanup::Scope;
use verdict::Verdict;

/// An answer to a delete with a stale `etag`.
#[derive(Clone)]
struct Stale {
    status: u16,
    /// The body of a refusal, or the `error` of an accepted one's operation,
    /// which is not done in its first answer.
    error: Value,
    /// Whether the job is gone then.
    gone: bool,
    /// The status of the reads after it, or [`SILENCE`], and of how many of
    /// its operation and of the job.
    unread: (u16, [usize; 2]),
}

/// In a status' place: no answer comes.
const SILENCE: u16 = 0;

const fn stale(status: u16, error: Value) -> Stale {
    let gone = false;
    Stale {
        status,
        error,
        gone,
        unread: (0, [0, 0]),
    }
}

/// `answer`, and the next `reads` (of its operation, of the job) answered
/// `status`.
fn unread(status: u16, reads: [usize; 2], answer: Stale) -> Stale {
    Stale {
        unread: (status, reads),
        ..answer
    }
}

/// `answer`, and the job gone.
fn gone(answer: Stale) -> Stale {
    Stale {
        gone: true,
        ..answer
    }
}

/// Cloud Run with the suite's one job.
#[derive(Default)]
struct Run {
    /// The job's `uid` and version.
    job: Option<(usize, usize)>,
    jobs: usize,
    versions: usize,
    /// The answers to come to a stale `etag`, the last one for good.
    answers: VecDeque<Stale>,
    /// Those to come to the current one, accepted after them.
    removals: VecDeque<Stale>,
    unread: (u16, [usize; 2]),
    operation: Value,
    /// Each delete: whether its `etag` was the current one.
    deletes: Vec<bool>,
}

impl Run {
    /// Whether this read gets no answer.
    fn silent(&mut self, of_job: usize) -> bool {
        let silent = self.unread.0 == SILENCE && self.unread.1[of_job] > 0;
        self.unread.1[of_job] -= usize::from(silent);
        silent
    }
}

#[derive(Deserialize)]
struct Asked {
    etag: Option<String>,
}

async fn serve(
    State((run, clock)): State<(Arc<Mutex<Run>>, Arc<ManualClock>)>,
    method: Method,
    uri: Uri,
    Query(asked): Query<Asked>,
) -> (StatusCode, Json<Value>) {
    let of_job = usize::from(uri.path() != "/v2/operations/o");
    if method == Method::GET && run.lock().unwrap().silent(of_job) {
        clock.advance(api::ANSWER);
        tokio::time::advance(api::ANSWER).await;
        return std::future::pending().await;
    }
    let mut run = run.lock().unwrap();
    let done = json!({"name": "operations/o", "done": true});
    let etag = |version| format!("\"v+{version}/=\"");
    let said = |run: &Run| {
        let Some((uid, version)) = run.job else {
            return (StatusCode::NOT_FOUND, json!({"error": {"code": 404}}));
        };
        let job = json!({"uid": uid.to_string(), "etag": etag(version), "labels": {}});
        (StatusCode::OK, job)
    };
    let (status, body) = match method {
        Method::POST => {
            assert!(run.job.is_none(), "made beside another");
            run.jobs += 1;
            run.versions += 1;
            run.job = Some((run.jobs, run.versions));
            (StatusCode::OK, done)
        }
        Method::PATCH => {
            run.versions += 1;
            run.job = Some((run.jobs, run.versions));
            (StatusCode::OK, done)
        }
        Method::DELETE => {
            let current = (run.job).is_some_and(|(_, version)| asked.etag == Some(etag(version)));
            run.deletes.push(current);
            let answer = if run.job.is_none() {
                stale(404, json!({"error": {"code": 404}}))
            } else if current {
                let accepted = || gone(stale(200, Value::Null));
                run.removals.pop_front().unwrap_or_else(accepted)
            } else {
                let next = run.answers.pop_front().unwrap();
                if run.answers.is_empty() {
                    run.answers.push_back(next.clone());
                }
                next
            };
            run.unread = answer.unread;
            if answer.gone {
                run.job = None;
            }
            if answer.status == 200 {
                run.operation = json!({"name": "operations/o", "done": true, "error": answer.error,
                    "response": {"creator": "someone@p"}});
                (StatusCode::OK, json!({"name": "operations/o"}))
            } else {
                let status = StatusCode::from_u16(answer.status).unwrap();
                (status, answer.error)
            }
        }
        _ if run.unread.1[of_job] > 0 => {
            run.unread.1[of_job] -= 1;
            let status = StatusCode::from_u16(run.unread.0).unwrap();
            (status, json!({"error": {"code": run.unread.0}}))
        }
        _ if of_job == 0 => (StatusCode::OK, run.operation.clone()),
        _ => said(&run),
    };
    drop(run);
    (status, Json(body))
}

/// The point's verdict where the deletes with a stale `etag` are answered
/// with `answers`, and the double then.
async fn point(answers: &[Stale]) -> (anyhow::Result<Verdict>, Run) {
    removing(answers, &[]).await
}

/// [`point`], where the deletes with the current `etag` are answered with
/// `removals` first.
async fn removing(answers: &[Stale], removals: &[Stale]) -> (anyhow::Result<Verdict>, Run) {
    let run = Arc::new(Mutex::new(Run {
        answers: answers.iter().cloned().collect(),
        removals: removals.iter().cloned().collect(),
        ..Run::default()
    }));
    let clock = Arc::new(ManualClock::new(Duration::ZERO));
    let app = (Router::new().fallback(serve)).with_state((run.clone(), clock.clone()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let api = Api {
        credentials: Arc::new(Credentials::fixed("ya29.contract", clock.clone())),
        clock,
    };
    let bases = Bases {
        storage: String::new(),
        run: base,
        artifacts: String::new(),
        resources: String::new(),
        iam: String::new(),
    };
    let scope = Scope {
        api: &api,
        bases: &bases,
        project: "p",
        region: "europe-west1",
        prefix: "sc-contract",
    };
    let verdict = stale_job::verdict(&scope).await;
    let run = std::mem::take(&mut *run.lock().unwrap());
    (verdict, run)
}

/// Google's refusal of a service's delete (`contract_stale_etag`).
fn conflict(code: u16) -> Value {
    json!({"error": {"code": code, "status": "ABORTED", "message":
        "Conflict for resource 'j': version '1' was specified but current version is '2'."}})
}

#[tokio::test(start_paused = true)]
async fn the_stale_job_point_holds_where_the_delete_is_refused_409() {
    let (verdict, run) = point(&[stale(409, conflict(409))]).await;
    let Verdict { holds, seen } = verdict.unwrap();
    assert!(holds, "{seen}");
    let refused = format!(
        "the delete with the stale etag: 409 {}; the job then: there with its uid\n",
        conflict(409)
    );
    assert!(seen.starts_with(&refused), "{seen}");
    assert!(seen.ends_with("the job then: gone"), "{seen}");
    // a run's log is committed: it names nobody
    assert!(!seen.contains("someone@p"), "{seen}");
    assert_eq!((run.job, run.deletes), (None, vec![false, true]));
}

#[tokio::test(start_paused = true)]
async fn the_stale_job_point_fails_at_once_where_the_delete_is_accepted() {
    let (verdict, run) = point(&[gone(stale(200, Value::Null))]).await;
    let Verdict { holds, seen } = verdict.unwrap();
    assert!(!holds, "{seen}");
    let fault = "does not hold: a job's delete with a stale etag is refused: it was accepted and \
                 the job is gone; at fault are the adapter (remnants.rs) and its double";
    assert!(seen.starts_with(fault), "{seen}");
    assert_eq!((run.jobs, run.deletes), (1, vec![false]));
}

#[tokio::test(start_paused = true)]
async fn the_stale_job_point_fails_where_the_delete_is_refused_another_way() {
    let aborted = json!({"code": 10, "message": "try again"});
    let mismatch = json!({"code": 9, "message": "The etag does not match"});
    let at_fault = "is at fault too";
    for (answer, adapter) in [
        (stale(412, json!({"error": {"code": 412}})), "already"),
        (stale(400, conflict(400)), at_fault),
        (stale(200, aborted), at_fault),
        (stale(200, mismatch), at_fault),
    ] {
        let said = answer.error.to_string();
        let (verdict, run) = point(&[answer]).await;
        let Verdict { holds, seen } = verdict.unwrap();
        assert!(!holds && seen.contains(&said), "{seen}");
        let cause = seen.lines().next().unwrap();
        assert!(
            cause.contains("the double's 409 is wrong") && cause.contains(adapter),
            "{cause}"
        );
        assert_eq!((run.job, run.deletes), (None, vec![false, true]), "{seen}");
    }
}

/// Answers that say nothing of the `etag`: each is asked again, of a job made
/// anew once the first is gone, and nothing else gives no verdict.
#[tokio::test(start_paused = true)]
async fn the_stale_job_point_asks_again_what_says_nothing_of_the_etag() {
    let error = |code: u16, message: &str| json!({"error": {"code": code, "message": message}});
    let passing = [
        stale(503, error(503, "unavailable")),
        stale(429, error(429, "quota")),
        stale(401, error(401, "no token")),
        stale(403, error(403, "denied")),
        stale(409, error(409, "the job is being deleted")),
        stale(200, json!({"code": 13, "message": "internal"})),
        gone(stale(500, error(500, "internal"))),
        gone(stale(200, json!({"code": 13, "message": "internal"}))),
    ];
    let mut answers = passing.to_vec();
    answers.push(stale(409, conflict(409)));
    let (verdict, run) = point(&answers).await;
    let Verdict { holds, seen } = verdict.unwrap();
    assert!(holds, "{seen}");
    assert_eq!((run.jobs, run.deletes.len()), (3, answers.len() + 1));
    assert_eq!(run.job, None);

    for answer in passing {
        let said = answer.error.to_string();
        let (verdict, run) = point(&[answer]).await;
        let broke = format!("{:#}", verdict.err().expect("no verdict"));
        assert!(broke.contains(&said), "{broke}");
        assert_eq!(run.deletes, [false; 13], "{broke}");
    }
}

/// The same where the job cannot be read after the delete either, as when
/// the suite's access is taken away.
#[tokio::test(start_paused = true)]
async fn the_stale_job_point_asks_again_where_the_job_cannot_be_read() {
    let denied = |code: u16| unread(code, [0, 2], stale(code, json!({"error": {"code": code}})));
    let refused = stale(409, conflict(409));
    for code in [401, 403, 503] {
        let (verdict, run) = point(&[denied(code)]).await;
        let broke = format!("{:#}", verdict.err().expect("no verdict"));
        assert!(broke.contains("the job then: not read"), "{broke}");
        assert_eq!(run.deletes, [false; 13], "{broke}");

        // a denial that ends, of either delete
        let (verdict, run) = removing(&[denied(code), refused.clone()], &[denied(code)]).await;
        let Verdict { holds, seen } = verdict.unwrap();
        assert!(holds, "{seen}");
        assert_eq!(run.job, None);
        assert_eq!(run.deletes, [false, false, true, true]);
    }

    // the last delete took the job, which only a later read tells
    let untold = unread(503, [0, 1], gone(stale(503, json!({}))));
    let (verdict, run) = removing(&[refused], &[untold]).await;
    let Verdict { holds, seen } = verdict.unwrap();
    assert!(holds && seen.ends_with("read again: gone"), "{seen}");
    assert_eq!((run.job, run.deletes), (None, vec![false, true]));
}

/// A delete that said something, or was accepted, stands: only the reads of
/// its operation and of the job are asked again, and no verdict comes where
/// they never tell, also where they get no answer.
#[tokio::test(start_paused = true)]
async fn the_stale_job_point_sends_no_second_delete_where_only_a_read_failed() {
    let accepted = gone(stale(200, Value::Null));
    let refused = stale(409, conflict(409));
    for (code, told) in [
        (401, "401"),
        (403, "403"),
        (503, "503"),
        (SILENCE, "no whole answer in 60s"),
    ] {
        for reads in [[0, 1], [1, 0], [3, 3]] {
            let (verdict, run) = point(&[unread(code, reads, accepted.clone())]).await;
            let Verdict { holds, seen } = verdict.unwrap();
            assert!(!holds && seen.contains("it was accepted"), "{seen}");
            assert_eq!((run.jobs, run.deletes), (1, vec![false]), "{seen}");

            let answer = unread(code, reads, refused.clone());
            let (verdict, run) =
                removing(&[answer], &[unread(code, reads, accepted.clone())]).await;
            let Verdict { holds, seen } = verdict.unwrap();
            assert!(holds, "{seen}");
            let made = (run.jobs, run.job, run.deletes);
            assert_eq!(made, (1, None, vec![false, true]), "{seen}");
        }
        for (reads, what) in [
            ([0, usize::MAX], "the job then: not read"),
            ([usize::MAX, 0], "the operation not read"),
        ] {
            let began = Instant::now();
            let (verdict, run) = point(&[unread(code, reads, accepted.clone())]).await;
            assert!(began.elapsed() < Duration::from_mins(15), "no limit kept");
            let broke = format!("{:#}", verdict.err().expect("no verdict"));
            assert!(broke.contains(what) && broke.contains(told), "{broke}");
            assert_eq!((run.jobs, run.deletes), (1, vec![false]), "{broke}");
        }
    }
}
