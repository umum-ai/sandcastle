//! The outside reads the runs of the roots ask again (`docs/builds.md`, "The
//! reads of a run"): a plan, an apply and a drift plan, each on GitHub over
//! HTTP. A short fault of one changes nothing but that request; one that
//! goes on fails the roots read, and what a user is shown of it is the
//! error's text, with no address GitHub redirected to.

use std::{collections::BTreeMap, sync::Arc};

use sandcastle_core::roots::{DriftState, drift_read, drift_run_read, run_read};

use crate::common::{
    exe,
    meets::{Instead, shows_no_address},
    registry_checks::Fault,
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::{AGENT, applies, apply_by_comment, planned};
use drift::issue;
use drift_plan::{drifts, rest};
use planning::{APPROVER, NET_DNS, approved, opened, published, starts};

const VERSION: &str = "1.12.0";
/// The two files of a binary's download, by the end of their names.
const DOWNLOAD: [&str; 2] = ["SHA256SUMS", ".zip"];
const USED_UP: &str = ": asked 6 times, the last time: ";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Plan,
    Apply,
    Drift,
}

/// What a run left: the state of each root, the plans, applies and drift
/// plans a tool made, and the executions started of each.
type End = (BTreeMap<String, String>, [usize; 3], [usize; 3]);

/// A run started and not begun yet, whose binary is kept nowhere: all it
/// reads is ahead of it.
struct Due {
    w: RootsWorld,
    plans: Arc<FakePlans>,
    kind: Kind,
    /// The PR, of a plan and an apply.
    n: u64,
    /// The commit of each repository it checks out, in order.
    commits: Vec<(String, String)>,
}

impl Due {
    async fn new(kind: Kind) -> Self {
        let iac = format!("iac: {{binary: tofu, version: {VERSION}}}\n");
        let mut w = RootsWorld::new_with(&[NET_DNS], &iac).await;
        let source = w.h.settings.iac_releases.clone();
        let exe = exe(VERSION, "release");
        w.h.releases.publish(&source, VERSION, &exe, None);
        let plans = FakePlans::new();
        let n = match kind {
            Kind::Plan => approved(&mut w, NET_DNS.name).await.0,
            Kind::Apply => {
                let (n, set) = planned(&mut w, NET_DNS.name, &plans).await;
                apply_by_comment(&mut w, APPROVER, n, &set).await;
                w.pass().await;
                std::fs::remove_dir_all(w.h.data.path().join("iac")).unwrap();
                n
            }
            Kind::Drift => {
                plans.drifted.lock().unwrap().push("roots/network".into());
                w.pass().await;
                0
            }
        };
        let commits = if kind == Kind::Drift {
            let run = drift_run_read(&*w.h.store).unwrap().1.unwrap();
            let commit = |r: sandcastle_core::roots::DriftRepo| (r.repo, r.commit.unwrap());
            run.repos.into_iter().map(commit).collect()
        } else {
            let run = run_read(&*w.h.store, &starts(&w)[0].run).unwrap();
            vec![(PLATFORM.into(), run.unwrap().1.merge)]
        };
        w.seen.lock().unwrap().clear();
        w.h.releases.asked.lock().unwrap().clear();
        Self {
            w,
            plans,
            kind,
            n,
            commits,
        }
    }

    /// What it asks GitHub, in order: each commit's lookup and archive.
    fn reads(&self) -> Vec<String> {
        let read = |(repo, sha): &(String, String)| {
            ["commits", "tarball"].map(|what| format!("/repos/{repo}/{what}/{sha}"))
        };
        self.commits.iter().flat_map(read).collect()
    }

    /// The execution to its end, the clock moving on while it waits: what it
    /// asked of GitHub and of the publisher.
    async fn run(&self) -> [Vec<String>; 2] {
        let Self { w, plans, .. } = self;
        let ended = match self.kind {
            Kind::Plan => {
                let start = starts(w).pop().unwrap();
                let run = w.f.root_run(&w.h, &start, PLATFORM, plans);
                let set = Box::pin(w.h.driven(run.run(&start.run))).await;
                set.unwrap().is_some()
            }
            Kind::Apply => {
                let start = applies(w).pop().unwrap();
                let run = w.f.root_run(&w.h, &start, PLATFORM, plans);
                Box::pin(w.h.driven(run.apply(&start.run))).await.unwrap()
            }
            Kind::Drift => {
                let start = drifts(w).pop().unwrap();
                let run = w.f.drift_run(&w.h, &start, plans);
                Box::pin(w.h.driven(run.run(&start.run))).await.unwrap()
            }
        };
        assert!(ended);
        let seen = w.seen.lock().unwrap().clone().into_iter();
        // not the downloads a redirect led to
        let asked = seen.map(|s| s.path).filter(|p| p.starts_with("/repos/"));
        [asked.collect(), w.h.releases.asked.lock().unwrap().clone()]
    }

    /// What it left, once the next pass recorded it.
    async fn end(&self) -> End {
        let w = &self.w;
        w.pass().await;
        let states = if self.kind == Kind::Drift {
            let plans = self.commits.iter().flat_map(|(repo, _)| {
                let drift = drift_read(&*w.h.store, repo).unwrap().1;
                drift.plans.into_iter()
            });
            plans.map(|(r, f)| (r, format!("{:?}", f.state))).collect()
        } else {
            let (code, status) = status::status(w, AGENT, self.n).await;
            assert_eq!(code, 200, "{status}");
            status::states(&status).into_iter().collect()
        };
        let drifted = self.plans.drifts.lock().unwrap().len();
        let tools = [self.plans.planned().len(), self.plans.applies().len()];
        (
            states,
            [tools[0], tools[1], drifted],
            [starts(w).len(), applies(w).len(), drifts(w).len()],
        )
    }
}

/// `asked` with its `at`th asked twice.
fn twice(asked: &[String], at: usize) -> Vec<String> {
    let mut all = asked.to_vec();
    all.insert(at, all[at].clone());
    all
}

/// A run of `kind`, then again with each of its reads met by one 503: it
/// ends as without, in the same execution, having asked that read once more.
async fn each_read_met_once(kind: Kind) {
    let plain = Due::new(kind).await;
    let [asked, downloads] = plain.run().await;
    assert_eq!(asked, plain.reads());
    assert_eq!(downloads.len(), 2, "{downloads:?}");
    let end = plain.end().await;
    let state = match kind {
        Kind::Plan => "planned",
        Kind::Apply => "applied",
        Kind::Drift => "Drifted",
    };
    assert_eq!(end.0["network"], state);
    for at in 0..asked.len() {
        let due = Due::new(kind).await;
        let reads = due.reads();
        due.w.gate.meets.set(&reads[at], 1, Instead::Status(503));
        let met = due.run().await;
        assert_eq!(met, [twice(&reads, at), downloads.clone()], "{kind:?}");
        assert_eq!(due.end().await, end, "{}", reads[at]);
    }
    for (at, file) in DOWNLOAD.into_iter().enumerate() {
        let due = Due::new(kind).await;
        due.w.h.releases.meet(file, 1, Fault::Status(503));
        let met = due.run().await;
        assert_eq!(met, [due.reads(), twice(&downloads, at)], "{kind:?}");
        assert_eq!(due.end().await, end, "{file}");
    }
}

#[tokio::test]
async fn one_fault_of_any_read_of_a_root_run_leaves_the_same_plan_set() {
    each_read_met_once(Kind::Plan).await;
}

#[tokio::test]
async fn one_fault_of_any_read_of_an_apply_run_leaves_the_same_outcomes() {
    each_read_met_once(Kind::Apply).await;
}

#[tokio::test]
async fn one_fault_of_any_read_of_a_drift_run_leaves_the_same_drift() {
    each_read_met_once(Kind::Drift).await;
}

impl Due {
    /// The run on a read of [`PLATFORM`] that never answers as it should:
    /// its roots failed, no tool ran on them, and every surface shows the
    /// error's text alone, which is given. `asked`: how often that read was
    /// made (of the publisher: for each repository checked out).
    async fn failed(&self, read: &str, asked: usize) -> String {
        let w = &self.w;
        let before = self.plans.planned().len();
        let [github, publisher] = self.run().await;
        let times = |all: &[String]| all.iter().filter(|r| r.ends_with(read)).count();
        let times = times(&github) + times(&publisher) / self.commits.len();
        assert_eq!(times, asked, "{read}: {github:?}, {publisher:?}");
        let (states, tools, _) = self.end().await;
        assert_eq!((tools[0], tools[1]), (before, 0), "{read}");
        if self.kind == Kind::Drift {
            return self.drift_failed().await;
        }
        assert_eq!(states["network"], "failed");
        let (_, shown) = status::status(w, AGENT, self.n).await;
        let error = shown["roots"][0]["cause"].as_str().unwrap().to_owned();
        let reply = published(w, self.n).await;
        assert!(reply.contains(&error), "{error}: {reply}");
        let set = w.record(self.n).approved.unwrap().sets.remove(0);
        let link = match set.apply {
            Some(apply) => apply.roots[0].link.clone(),
            None => set.roots[0].link.clone(),
        };
        assert!(reply.contains(&link), "{reply}");
        assert_eq!(opened(w, &link).await, error);
        shows_no_address(&reply);
        shows_no_address(&shown.to_string());
        error
    }

    /// [`Due::failed`] of a drift plan: the issue shows the state and the
    /// link, whose output alone holds the error, for accounts of `allow`.
    async fn drift_failed(&self) -> String {
        let w = &self.w;
        let plans = drift_read(&*w.h.store, PLATFORM).unwrap().1.plans;
        assert!(plans.values().all(|f| f.state == DriftState::Failed));
        let run = drifts(w).pop().unwrap().run;
        let path = format!("/{run}/network");
        let (code, output) = rest(w, "GET", Some(AGENT), &path).await;
        assert_eq!(code, 200, "{output}");
        shows_no_address(&output.to_string());
        for user in [None, Some(drift_plan::OUTSIDER)] {
            assert_eq!(rest(w, "GET", user, &path).await.0, 401);
        }
        let error = output["output"].as_str().unwrap().to_owned();
        let (_, body) = issue(w).await.expect("a drift issue");
        let (day, sha) = (run.split('.').next().unwrap(), &self.commits[1].1);
        let link = format!("{}v1/drift-plans{path}", w.url);
        let entry =
            format!("- `network`: **plan failed** since {day} on {sha}: its [output]({link}).");
        assert!(body.lines().any(|l| l == entry), "{entry}: {body}");
        for part in [error.trim(), "asked", "answered", "GET"] {
            assert!(!body.contains(part), "{part}: {body}");
        }
        shows_no_address(&body);
        error
    }
}

/// Each read of a run of `kind` that goes on failing, and each answer that
/// settles one: the roots fail with the error's text, nothing else of the
/// failure is shown.
async fn reads_that_fail(kind: Kind) {
    let (commits, tarball) = ("commits", "tarball");
    for (read, instead, asked, said) in [
        (commits, Instead::Status(503), 6, "answered 503"),
        (commits, Instead::Status(404), 1, "is no commit of"),
        (commits, Instead::Status(401), 1, "401 Unauthorized"),
        (commits, Instead::Status(403), 1, "403 Forbidden"),
        (tarball, Instead::Breaks, 6, "error sending request"),
        (tarball, Instead::Answers(503), 6, "answered 503"),
        (tarball, Instead::Answers(403), 1, "403 Forbidden"),
    ] {
        let due = Due::new(kind).await;
        let sha = due.commits.last().unwrap().1.clone();
        let what = format!("/repos/{PLATFORM}/{read}/{sha}");
        due.w.gate.meets.set(&what, usize::MAX, instead);
        let error = due.failed(&what, asked).await;
        assert!(error.contains(said), "{kind:?}: {error}");
        assert!(error.contains(&sha), "{kind:?}: {error}");
        let used_up = format!("GET {}{what}{USED_UP}{said}", due.w.f.base);
        assert_eq!(error.contains(&used_up), asked > 1, "{error}");
    }
    for file in DOWNLOAD {
        let due = Due::new(kind).await;
        due.w.h.releases.meet(file, usize::MAX, Fault::Status(503));
        let error = due.failed(file, 6).await;
        let said = format!("{file} failed{USED_UP}the publisher: answered 503");
        assert!(error.contains(&said), "{kind:?}: {error}");
    }
}

#[tokio::test]
async fn a_read_of_a_root_run_that_goes_on_failing_fails_its_plans_showing_the_error_alone() {
    reads_that_fail(Kind::Plan).await;
}

#[tokio::test]
async fn a_read_of_an_apply_run_that_goes_on_failing_fails_its_roots_showing_the_error_alone() {
    reads_that_fail(Kind::Apply).await;
}

#[tokio::test]
async fn a_read_of_a_drift_run_that_goes_on_failing_is_shown_behind_its_link_alone() {
    reads_that_fail(Kind::Drift).await;
}
