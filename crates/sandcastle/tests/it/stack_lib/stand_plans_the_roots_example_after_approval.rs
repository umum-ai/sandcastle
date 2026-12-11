//! Criterion 11 on the local stand's roots example: from the start of
//! [`super::stand_opens_the_roots_example`], an approval by the form of the
//! PR's page on the fake GitHub, the root run and the reply it leaves.

use axum::{body::Body, extract::Request, http::StatusCode};
use tower::ServiceExt;

use super::stand_opens_the_roots_example::{Example, REPO, get};
use crate::common::{root_plans::FakePlans, send};

/// Criterion 11: from that start, the approver approves the second PR by
/// the form of its page on the fake GitHub, as a browser posts it; a pass
/// makes the merge commit and starts the root run, which plans `network`
/// alone, and a pass publishes the plan set: that PR's one reply, on that
/// repository and PR alone, shows `network`'s plan with its excerpt and a
/// link that opens its full output, and `app` waiting for `network`'s apply.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stand_plans_the_roots_example_after_approval() {
    let mut e = Example::started().await;
    let id = e.record(2).approval.unwrap();
    assert_eq!(
        e.printed("SANDCASTLE_ROOTS_BOTH_APPROVE")
            .rsplit(' ')
            .next(),
        Some(id.as_str())
    );
    let page = format!("/{REPO}/pull/2");
    let (status, html) = send(e.f.fake.clone(), get(&page)).await;
    assert_eq!(status, 200, "{html}");
    assert!(
        html.contains("<form method=\"post\">") && html.contains("name=\"login\""),
        "{html}"
    );
    let form = Request::post(&page)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(format!(
            "login=demo-approver&body=sandcastle+approve+{id}&created_at="
        )))
        .unwrap();
    let posted = e.f.fake.clone().oneshot(form).await.unwrap();
    assert_eq!(posted.status(), StatusCode::SEE_OTHER);
    // the comment's delivery, handled: the approval recorded
    while e.record(2).approved.is_none() {
        e.f.answers.recv().await.unwrap();
    }

    sandcastle_server::reconcile(&e.f.ops).await;
    let start = {
        let starts = e.h.executor.roots.lock().unwrap().clone();
        let [one] = starts.as_slice() else {
            panic!("{starts:#?}")
        };
        one.clone()
    };
    let plans = FakePlans::new();
    let run = e.f.root_run(&e.h, &start, REPO, &plans);
    let set = run.run(&start.run).await.unwrap().expect("its plan set");
    assert_eq!(plans.roots(&["roots/network"]), ["roots/network"]);
    sandcastle_server::reconcile(&e.f.ops).await;

    let reply = e.reply(2).await;
    let saved = e
        .record(2)
        .approved
        .and_then(|a| a.sets.into_iter().next())
        .expect("the plan set");
    assert_eq!(saved.id, set);
    let [network] = saved.roots.as_slice() else {
        panic!("{saved:#?}")
    };
    assert!(
        reply.contains("`network` (`roots/network`): planned"),
        "{reply}"
    );
    assert!(reply.contains(&network.excerpt), "{reply}");
    assert!(
        reply.contains(&format!("[full output]({})", network.link)),
        "{reply}"
    );
    assert!(
        reply.contains("\n`app`: waits for the apply of `network`"),
        "{reply}"
    );
    // the PR's page renders the link a user follows
    let (_, html) = send(e.f.fake.clone(), get(&page)).await;
    assert!(
        html.contains(&format!("<a href=\"{}\">full output</a>", network.link)),
        "{html}"
    );
    let path = (network.link)
        .strip_prefix(e.url.trim_end_matches('/'))
        .expect(&network.link);
    let (status, full) = send(e.f.router.clone(), get(path)).await;
    assert_eq!(status, 200, "{full}");
    assert!(
        full.contains("Plan of ") && full.contains("roots/network"),
        "{full}"
    );

    // on that repository and PR alone
    assert!(!e.reply(1).await.contains("Plan set"));
    for (repo, n) in [("demo/hello", 2), ("demo/hello", 1)] {
        let elsewhere = e.comments(repo, n).await;
        assert!(
            !elsewhere.iter().any(|c| c["body"]
                .as_str()
                .unwrap()
                .contains("sandcastle-reply: roots-")),
            "{elsewhere:#?}"
        );
    }
}
