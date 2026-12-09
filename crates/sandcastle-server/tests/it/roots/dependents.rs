//! Dependent roots (PRD §14, docs/roots.md): once every upstream root of a
//! selected root is applied, a pass plans it on the same merge commit in a
//! plan set of its own, by a root run of its own, after reading the PR's
//! live head and base.

use crate::common::{
    root_plans::FakePlans,
    roots_world::{Branch, PLATFORM, RootsWorld},
};

use super::*;

use sandcastle_core::store::Store as _;

use applying::{applied, apply_by_comment, apply_start, offered, planned, run_apply};
use planning::{APPROVER, NET_APP, approval_of, published, run, starts};

/// `cache` follows `network`, as `app` does; `front` follows `network` and
/// `app`.
const MORE: &str = "  - {name: cache, repo: demo/hello, path: roots/cache, depends_on: [network]}
  - {name: front, repo: demo/hello, path: roots/front, depends_on: [network, app]}
";

/// A branch changing `network`, `app` and `cache`.
const NET_APP_CACHE: Branch = Branch {
    name: "change-network-app-cache",
    base: "main",
    files: &[
        ("roots/network/main.tf", "# network, changed\n"),
        ("roots/app/main.tf", "# app, changed\n"),
        ("roots/cache/main.tf", "# cache\n"),
    ],
};

/// The root the run of `start` plans, alone in its set.
fn root_of(w: &RootsWorld, start: &crate::common::root_plans::RootStart) -> String {
    let run = sandcastle_core::roots::run_read(&*w.h.store, &start.run);
    let run = run.unwrap().unwrap().1;
    let [root] = run.plan.as_slice() else {
        panic!("{run:?}")
    };
    root.name.clone()
}

#[tokio::test]
async fn dependent_roots_planned_in_own_sets() {
    let mut w = RootsWorld::new_with(&[NET_APP_CACHE], false, MORE).await;
    let plans = FakePlans::new();
    let (n, first) = planned(&mut w, NET_APP_CACHE.name, &plans).await;
    let body = w.reply(n).await;
    for root in ["app", "cache"] {
        assert!(
            body.contains(&format!("`{root}`: waits for the apply of `network`")),
            "{body}"
        );
    }
    applied(&mut w, n, &first, &plans).await;
    // the pass that published network's apply started a run of each
    let runs = starts(&w)[1..].to_vec();
    assert_eq!(runs.len(), 2, "{runs:#?}");
    assert_ne!(runs[0].run, runs[1].run);
    let approval = w.id(n);
    let mut by_root = std::collections::BTreeMap::new();
    for start in &runs {
        assert_eq!(approval_of(&w, start), approval);
        by_root.insert(root_of(&w, start), start.clone());
    }
    // app's run held while cache's plans
    let release = plans.hold();
    let holding = {
        let run = w.f.root_run(&w.h, &by_root["app"], PLATFORM, &plans);
        let set = by_root["app"].run.clone();
        tokio::spawn(async move { run.run(&set).await.unwrap() })
    };
    plans.held.notified().await;
    assert!(run(&w, &by_root["cache"], &plans).await.is_some());
    release.send(()).unwrap();
    assert!(holding.await.unwrap().is_some());
    assert_eq!(starts(&w).len(), 3);
    let body = published(&w, n).await;
    let offered_ids = offered(&body);
    let (app, cache) = (by_root["app"].run.clone(), by_root["cache"].run.clone());
    assert_eq!(offered_ids, [app.clone(), cache.clone()], "{body}");
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    for set in w.record(n).approved.unwrap().sets {
        assert_eq!(set.merge, merge);
    }

    // B's set applied by the id from the reply: C's still offered
    let body = applied(&mut w, n, &offered_ids[0], &plans).await;
    assert_eq!(offered(&body), std::slice::from_ref(&cache), "{body}");
    assert!(applying::shows(&body, "app", "applied"), "{body}");
    let body = applied(&mut w, n, &cache, &plans).await;
    assert!(applying::shows(&body, "cache", "applied"), "{body}");
    assert!(body.contains("Every selected root is applied"), "{body}");
    // each apply was given its own root's saved bytes
    let sets = [(first, "network"), (app, "app"), (cache, "cache")];
    let done = plans.applies();
    assert_eq!(done.len(), 3);
    for (set, root) in sets {
        let saved =
            w.h.store
                .get(&format!("plans/{set}/{root}"))
                .unwrap()
                .unwrap();
        let one = done
            .iter()
            .find(|a| a.request.dir.ends_with(format!("roots/{root}")));
        assert_eq!(one.unwrap().plan, saved.value, "{root}");
    }
    assert_eq!(starts(&w).len(), 3);
}

#[tokio::test]
async fn dependent_plan_of_moved_pr_not_started() {
    // a push whose delivery has not come yet
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, set) = planned(&mut w, NET_APP.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    w.push(NET_APP.name, &[("roots/app/more.tf", "# more\n")])
        .await;
    for _ in 0..2 {
        w.pass().await;
    }
    assert_eq!(starts(&w).len(), 1);

    // a push while the pass reads the base branch, after the token
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let (n, set) = planned(&mut w, NET_APP.name, &plans).await;
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    let file = "roots/app/more.tf";
    super::apply_void::pushed_during_branch_read(&w, NET_APP.name, file).await;
    w.pass().await;
    assert_eq!(starts(&w).len(), 1);

    // a base moved while the pass reads the PR after its base branch
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let (n, set) = planned(&mut w, NET_APP.name, &plans).await;
    let old = w.id(n);
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    super::apply_void::base_moved_during_pr_read(&w, n).await;
    w.pass().await;
    assert_eq!(starts(&w).len(), 1);
    super::apply_void::voided_by_new_id(&w, n, &set, &old).await;

    // a moved base
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let (n, set) = planned(&mut w, NET_APP.name, &plans).await;
    let old = w.id(n);
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    w.push("main", &[("README.md", "the base moved on\n")])
        .await;
    for _ in 0..2 {
        w.pass().await;
    }
    assert_eq!(starts(&w).len(), 1);
    let new = w.id(n);
    assert_ne!(new, old);
    let body = w.reply(n).await;
    assert!(
        body.contains(&format!("approval under the id `{new}`")),
        "{body}"
    );

    // a base moved while the pass starts the first of two dependent roots:
    // the second is not started under the old approval
    let mut w = RootsWorld::new_with(&[NET_APP_CACHE], false, MORE).await;
    let (n, set) = planned(&mut w, NET_APP_CACHE.name, &plans).await;
    let old = w.id(n);
    apply_by_comment(&mut w, APPROVER, n, &set).await;
    w.pass().await;
    assert!(run_apply(&w, &apply_start(&w, &set), &plans).await);
    let (release, held) = tokio::sync::oneshot::channel();
    *w.h.executor.root_hold.lock().unwrap() = Some(held);
    let pass = {
        let ops = w.f.ops.clone();
        tokio::spawn(async move { sandcastle_server::reconcile(&ops).await })
    };
    w.h.executor.root_held.notified().await;
    w.push("main", &[("README.md", "the base moved on\n")])
        .await;
    release.send(()).unwrap();
    pass.await.unwrap();
    w.pass().await;
    assert_eq!(starts(&w).len(), 2);
    assert_ne!(w.id(n), old);
}

#[tokio::test]
async fn root_with_two_upstreams_waits_for_both() {
    const BRANCH: Branch = Branch {
        name: "change-network-app-front",
        base: "main",
        files: &[
            ("roots/network/main.tf", "# network, changed\n"),
            ("roots/app/main.tf", "# app, changed\n"),
            ("roots/front/main.tf", "# front\n"),
        ],
    };
    let mut w = RootsWorld::new_with(&[BRANCH], false, MORE).await;
    let plans = FakePlans::new();
    let (n, first) = planned(&mut w, BRANCH.name, &plans).await;
    applied(&mut w, n, &first, &plans).await;
    // network applied: app planned, front still waits for app
    let [_, app] = starts(&w).try_into().unwrap();
    assert_eq!(root_of(&w, &app), "app");
    assert!(run(&w, &app, &plans).await.is_some());
    let body = published(&w, n).await;
    w.pass().await;
    assert_eq!(starts(&w).len(), 2);
    assert!(
        body.contains("`front`: waits for the apply of `network`, `app`"),
        "{body}"
    );
    let [set] = offered(&body).try_into().unwrap();
    applied(&mut w, n, &set, &plans).await;
    let all = starts(&w);
    assert_eq!(all.len(), 3);
    assert_eq!(root_of(&w, &all[2]), "front");
}
