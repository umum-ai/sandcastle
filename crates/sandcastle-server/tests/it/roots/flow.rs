//! The roots' flow moves on by itself under `serve`'s own loop
//! (engineering/system/overview.md#the-reconciler): the end of each run a pass
//! started or found is followed within seconds of the clock, and each step
//! a pass makes possible by the next pass at once. No test here calls a
//! pass or lets the interval pass.

use crate::common::{
    app::ops_on,
    roots_world::{PLATFORM, RootsWorld, Seen},
};

use super::*;

use applying::{offered, rest_apply, shows};
use flow_world::Flow;
use holding::{NET, holder, last_plan, pr, root_of};
use merge_advance::merged;
use planning::{APPROVER, NET_APP, NET_DNS, approve, starts};
use status::{states, status};

/// The set PR `n`'s reply offers last.
pub async fn offer(w: &RootsWorld, n: u64) -> String {
    let body = w.reply(n).await;
    offered(&body).last().expect(&body).clone()
}

/// Applies over REST the set PR `n`'s reply offers last; its run starts at
/// once, and is not run: the set.
pub async fn admit(f: &Flow, n: u64) -> String {
    let set = offer(f, n).await;
    let (code, applied) = rest_apply(f, APPROVER, &set).await;
    assert_eq!(code, 200, "{applied}");
    f.seconds(1).await;
    assert_eq!(f.apply_start().run, set);
    set
}

/// Opens a PR from `branch` and approves it, its root run started: its
/// number.
pub async fn approved(f: &mut Flow, branch: &str) -> u64 {
    let n = f.open(branch).await;
    let before = starts(f).len();
    approve(f, n).await;
    f.seconds(1).await;
    assert_eq!(starts(f).len(), before + 1);
    n
}

/// The state of each root of PR `n`, as its status reads it.
pub async fn read(w: &RootsWorld, n: u64) -> Vec<(String, String)> {
    let (code, read) = status(w, APPROVER, n).await;
    assert_eq!(code, 200, "{read}");
    states(&read)
}

pub fn are(states: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |(root, state): &(&str, &str)| ((*root).to_owned(), (*state).to_owned());
    states.iter().map(own).collect()
}

#[tokio::test]
async fn one_approval_goes_to_its_set() {
    let mut f = Flow::new(&[NET_DNS]).await;
    let n = approved(&mut f, NET_DNS.name).await;
    let set = f.run_plan().await;
    assert_eq!(offer(&f, n).await, set);
    let planned = are(&[("dns", "planned"), ("network", "planned")]);
    assert_eq!(read(&f, n).await, planned);
}

#[tokio::test]
async fn two_applies_go_to_the_merge() {
    let mut f = Flow::new(&[NET_APP]).await;
    let n = approved(&mut f, NET_APP.name).await;
    f.run_plan().await;
    admit(&f, n).await;
    let applying = are(&[("network", "applying"), ("app", "waiting_for_upstream")]);
    assert_eq!(read(&f, n).await, applying);
    f.run_apply().await;
    // its outcome shown, its dependent planned, its set offered
    assert!(shows(&f.reply(n).await, "network", "applied"));
    assert_eq!(last_plan(&f), ["app"]);
    f.run_plan().await;
    admit(&f, n).await;
    f.run_apply().await;
    merged(&f, n, &f.id(n), 1).await;
    assert_eq!(holder(&f, "network"), None);
}

#[tokio::test]
async fn a_merge_lets_the_waiting_pr_go_on() {
    let mut f = Flow::new(&[NET_DNS, NET]).await;
    let two = approved(&mut f, NET.name).await;
    f.run_plan().await;
    admit(&f, two).await;
    let one = approved(&mut f, NET_DNS.name).await;
    f.run_plan().await;
    let (_, st) = status(&f, APPROVER, one).await;
    let network = root_of(&st, "network");
    assert_eq!(
        (&network["state"], &network["waits_for"]),
        (&json!("waiting_for_holder"), &json!(pr(two)))
    );
    let url = network["waits_for_url"].as_str().unwrap();
    assert!(url.ends_with(&format!("/{PLATFORM}/pull/{two}")), "{url}");
    // #2's apply ends: it merges, and #1 is planned on the new base
    f.run_apply().await;
    assert!(f.record(two).approved.unwrap().merged);
    assert_eq!(last_plan(&f), ["dns", "network"]);
    let set = f.run_plan().await;
    assert_eq!(offer(&f, one).await, set);
    assert_eq!(f.record(one).base_sha, f.main().await);
}

/// A pass of another process (`sandcastle reconcile`) wins the claim of a
/// run: the pass of `serve` that finds it unfinished follows it as its own.
#[tokio::test]
async fn a_run_another_process_claimed_is_followed() {
    let mut f = Flow::new(&[NET]).await;
    let other = ops_on(&f.h, f.f.ops.settings.clone(), &f.f.github);
    let n = f.open(NET.name).await;
    // the pass of `serve` the approval starts is held as it reads the
    // control repository, while the other process's goes by
    let seen = f.seen.lock().unwrap().clone();
    let control = |s: &&Seen| s.path.starts_with("/repos/demo/control/");
    let read = seen.iter().rfind(control).unwrap();
    f.gate.arm(&read.method, &read.path);
    approve(&mut f, n).await;
    f.gate.reached.notified().await;
    sandcastle_server::reconcile(&other).await;
    f.gate.release.notify_one();
    f.seconds(1).await;
    let start = f.plan_start();
    let run = sandcastle_core::roots::run_read(&*f.h.store, &start.run);
    let run = run.unwrap().unwrap().1;
    assert_eq!((run.launcher, starts(&f).len()), (other.me.clone(), 1));
    let set = f.run_plan().await;
    assert_eq!(offer(&f, n).await, set);
}

#[tokio::test]
async fn a_killed_plan_run_starts_again() {
    let mut f = Flow::new(&[NET]).await;
    let n = approved(&mut f, NET.name).await;
    for start in 2..=3 {
        f.h.executor.kill(&f.plan_start().id);
        f.follow().await;
        assert_eq!(starts(&f).len(), start);
    }
    let set = f.run_plan().await;
    assert_eq!(offer(&f, n).await, set);
}

/// Three dead starts are all a run gets: its roots read failed then.
#[tokio::test]
async fn a_plan_run_that_gives_up_reads_failed() {
    let mut f = Flow::new(&[NET]).await;
    let n = approved(&mut f, NET.name).await;
    for _ in 0..3 {
        f.h.executor.kill(&f.plan_start().id);
        f.follow().await;
    }
    assert_eq!(starts(&f).len(), 3);
    assert!(f.reply(n).await.contains("**plan failed**"));
    let passes = f.passes();
    f.seconds(30).await;
    assert_eq!(f.passes(), passes);
}
