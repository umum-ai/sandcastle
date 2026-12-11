//! A failed apply of a long-lived root on Google Cloud is unlocked, planned
//! again and merged (`engineering/roots.md#unlock`), each step by the command
//! alone, without the tick: the tool's error, and a saved plan gone stale
//! because the root was changed outside Sandcastle.

use sandcastle_core::roots::ROOT_LOCKS;

use crate::gcp_world::{
    roots::{NETWORK_DNS_APP, PLATFORM, Roots, code},
    roots_backend::Backend,
};

/// How many applies of each root `tofu` was given.
fn applies(roots: &Roots) -> [usize; 3] {
    let ran = roots.tofu().ran();
    ["network", "dns", "app"].map(|root| {
        let of = ran.iter().filter(|r| r.verb == "apply" && r.root() == root);
        of.count()
    })
}

/// The PR of the three roots, its first set applied: `network` failed with
/// `cause`, `dns` applied.
async fn failed(cause: &str, breaks: impl FnOnce(&Roots)) -> (Roots, u64) {
    let roots = Roots::flowing().await;
    let n = roots.open(NETWORK_DNS_APP).await;
    roots.approve(n).await;
    roots.settled().await;
    breaks(&roots);
    roots.apply(&roots.set(n)).await;
    roots.settled().await;
    roots.tofu().fails(None);
    let states = [
        "network: failed",
        "app: waiting_for_upstream",
        "dns: applied",
    ];
    assert_eq!(roots.states(n).await, states);
    let reply = roots.reply(n).await;
    let command = format!("`sandcastle unlock-root {PLATFORM} network` plans it again");
    assert!(reply.contains(&command), "{reply}");
    assert!(reply.contains(cause), "{reply}");
    (roots, n)
}

/// The set due holds `planned` alone beside what was applied; applied.
async fn goes_on(roots: &Roots, n: u64, planned: &str) {
    let last = roots.record(n).approved.unwrap().sets.pop().unwrap();
    let names: Vec<&str> = last.roots.iter().map(|r| r.root.as_str()).collect();
    assert_eq!(names, [planned]);
    assert!(roots.reply(n).await.contains(&last.id));
    roots.apply(&last.id).await;
    roots.settled().await;
}

async fn to_the_merge(roots: &Roots, n: u64) {
    goes_on(roots, n, "network").await;
    goes_on(roots, n, "app").await;
    assert!(roots.record(n).approved.unwrap().merged);
    assert_eq!(applies(roots), [2, 1, 1]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_failed_by_the_tool_is_unlocked_with_the_cli_and_merged() {
    let cause = "Error creating Network: 403";
    let (roots, n) = failed(cause, |r| r.tofu().fails(Some("network"))).await;
    let [code, out, err] = roots.cli(&["unlock-root", PLATFORM, "network"]).await;
    assert_eq!(code, "0", "{err}");
    assert!(out.contains("replanned: true"), "{out}");
    roots.settled().await;
    to_the_merge(&roots, n).await;
}

/// `demo-outsider` may write to the repository and is no approver.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_failed_root_stays_held_for_an_outsiders_comment() {
    let cause = "Error creating Network: 403";
    let (roots, n) = failed(cause, |r| r.tofu().fails(Some("network"))).await;
    let names = roots.stand.google.names("store").into_iter();
    let holds: Vec<String> = names.filter(|k| k.starts_with(ROOT_LOCKS)).collect();
    let before = roots.stored(&holds[0]);
    let unlock = format!("sandcastle unlock-root {PLATFORM} network");
    roots.comment_by(("demo-outsider", 2), n, &unlock).await;
    roots.settled().await;
    let comments = format!("/repos/{PLATFORM}/issues/{n}/comments");
    let comments = roots.read(&comments).await;
    let answer = comments.as_array().unwrap().last().unwrap()["body"].to_string();
    assert!(answer.contains("(`not_approver`)"), "{answer}");
    assert_eq!(roots.stored(&holds[0]), before);
    assert_eq!(
        before["roots"]["network"]["hold"]["pr"],
        format!("{PLATFORM}#{n}")
    );
    assert_eq!(roots.executions("root-run").len(), 1, "planned again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn gcp_roots_failed_on_a_stale_plan_is_unlocked_by_comment_and_merged() {
    let changed = |roots: &Roots| {
        let (google, at) = (&roots.stand.google, code("network", "as it was"));
        let at = Backend::of(&at).unwrap();
        let mut state = at.state(google).unwrap();
        state["serial"] = (state["serial"].as_u64().unwrap() + 1).into();
        at.save(google, &state);
    };
    let (roots, n) = failed("Saved plan is stale", changed).await;
    let unlock = format!("sandcastle unlock-root {PLATFORM} network");
    roots.comment(n, &unlock).await;
    roots.settled().await;
    to_the_merge(&roots, n).await;
}
