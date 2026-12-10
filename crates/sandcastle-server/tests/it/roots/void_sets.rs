//! A newer plan set voids the older (PRD §14, docs/roots.md): once `app`'s
//! set is published after `network`'s was applied, a fresh apply of
//! `network`'s set is refused `void_plan_set` and changes nothing, while
//! the command that applied it, retried, answers its own admission; the
//! reply strikes the old id through and still shows what `network` applied
//! on which merge commit.

use std::sync::Arc;

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld, basis},
};

use super::*;

use applying::{
    applies, apply_by_comment, apply_start, offered, planned, rest_apply_keyed, run_apply, shows,
};
use planning::{APPROVER, NET_APP, published, run, starts};

/// `network`'s set `first` of PR `n` admitted (by the caller), applied by
/// its run, and `app`'s set planned and published after it: `app`'s set id
/// as the reply offers it.
pub async fn app_after(w: &RootsWorld, n: u64, first: &str, plans: &Arc<FakePlans>) -> String {
    w.pass().await;
    assert!(run_apply(w, &apply_start(w, first), plans).await);
    w.pass().await;
    let [_, app] = starts(w).try_into().unwrap();
    assert!(run(w, &app, plans).await.is_some());
    let body = published(w, n).await;
    assert_eq!(offered(&body), std::slice::from_ref(&app.run), "{body}");
    app.run
}

/// Nothing more was applied than `network`'s one run, and the reply strikes
/// `first` through while it shows `network` applied on its merge commit.
async fn unchanged(w: &RootsWorld, n: u64, first: &str, plans: &FakePlans) {
    w.pass().await;
    assert_eq!(applies(w).len(), 1);
    assert_eq!(plans.applies().len(), 1);
    let body = w.reply(n).await;
    let merge = w.record(n).approved.unwrap().merge.unwrap();
    assert!(
        body.contains(&format!(
            "Plan set ~~`{first}`~~ on the merge commit `{merge}`, void"
        )),
        "{body}"
    );
    assert!(shows(&body, "network", "applied"), "{body}");
}

#[tokio::test]
async fn roots_newer_plan_voids_older_sets_by_comment() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, first) = planned(&mut w, NET_APP.name, &plans).await;
    let answer = apply_by_comment(&mut w, APPROVER, n, &first).await;
    assert!(answer.contains(&first), "{answer}");
    app_after(&w, n, &first, &plans).await;

    let refused = apply_by_comment(&mut w, APPROVER, n, &first).await;
    assert!(refused.contains("(`void_plan_set`)"), "{refused}");
    unchanged(&w, n, &first, &plans).await;
    // the comment that applied it, taken again (a redelivery, a reply
    // recovered), answers its own admission
    let admission = sandcastle_core::roots::apply_read(&*w.h.store, &first);
    let request = admission.unwrap().unwrap().1.admission.request;
    let on = basis(PLATFORM, n);
    let again =
        w.f.ops
            .apply_set("demo-approver", &first, Some(&on), &request);
    let again = again.await.unwrap();
    assert_eq!(
        (again.id.as_str(), again.roots.as_slice()),
        (first.as_str(), ["network".to_owned()].as_slice())
    );
    unchanged(&w, n, &first, &plans).await;
}

#[tokio::test]
async fn roots_newer_plan_voids_older_sets_over_rest() {
    let mut w = RootsWorld::new(&[NET_APP], false).await;
    let plans = FakePlans::new();
    let (n, first) = planned(&mut w, NET_APP.name, &plans).await;
    let (status, applied) = rest_apply_keyed(&w, APPROVER, &first, Some("apply-network")).await;
    assert_eq!(status, 200, "{applied}");
    app_after(&w, n, &first, &plans).await;

    let (status, refused) = rest_apply_keyed(&w, APPROVER, &first, None).await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("void_plan_set")),
        "{refused}"
    );
    unchanged(&w, n, &first, &plans).await;
    let again = rest_apply_keyed(&w, APPROVER, &first, Some("apply-network")).await;
    assert_eq!(again, (200, applied));
    unchanged(&w, n, &first, &plans).await;
}
