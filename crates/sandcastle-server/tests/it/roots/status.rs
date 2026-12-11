//! The read of a PR's roots over REST (`GET
//! /v1/roots/{owner}/{repo}/{number}`, docs/reference/rest.md): its approval, each
//! selected root's state in `depends_on` order, its plan sets, Sandcastle's
//! merge record apart from GitHub's view.

use axum::{body::Body, extract::Request};

use crate::common::{
    root_plans::FakePlans,
    roots_world::{PLATFORM, RootsWorld},
};

use super::*;

use applying::AGENT;
use planning::{APPROVER, NET_APP, approve, published, run, started};

/// `GET /v1/roots/demo/hello/{n}` as the demo account `user`: its status
/// and JSON.
pub async fn status(w: &RootsWorld, user: usize, n: u64) -> (u16, Value) {
    let request = Request::get(format!("/v1/roots/{PLATFORM}/{n}"))
        .header("authorization", format!("Bearer {}", w.token(user)))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(w.f.router.clone(), request).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

/// The state of each root of `status`, in order.
pub fn states(status: &Value) -> Vec<(String, String)> {
    let roots = status["roots"].as_array().unwrap().iter();
    roots
        .map(|r| {
            (
                r["root"].as_str().unwrap().into(),
                r["state"].as_str().unwrap().into(),
            )
        })
        .collect()
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(a, b)| ((*a).into(), (*b).into()))
        .collect()
}

/// Sampled before the approval, between the approval and the first plan's
/// publication, and after it, by an approver and by an account of `allow`
/// alike.
#[tokio::test]
async fn roots_status_over_rest() {
    let mut w = RootsWorld::new(&[NET_APP]).await;
    let n = w.open(NET_APP.name).await;
    let id = w.id(n);
    let (code, before) = status(&w, AGENT, n).await;
    assert_eq!(code, 200, "{before}");
    assert_eq!(
        (before["basis"].as_str(), before["approval"].as_str()),
        (Some(&*format!("{PLATFORM}#{n}")), Some(id.as_str()))
    );
    assert_eq!(before["approved"], false);
    let waiting = [
        ("network", "waiting_for_approval"),
        ("app", "waiting_for_approval"),
    ];
    assert_eq!(states(&before), pairs(&waiting));

    approve(&mut w, n).await;
    w.pass().await;
    for user in [AGENT, APPROVER] {
        let (code, approved) = status(&w, user, n).await;
        assert_eq!(code, 200, "{approved}");
        assert_eq!(
            (
                approved["approved"].as_bool(),
                approved["approved_by"].as_str()
            ),
            (Some(true), Some("demo-approver"))
        );
        let waiting = [
            ("network", "waiting_for_plan"),
            ("app", "waiting_for_upstream"),
        ];
        assert_eq!(states(&approved), pairs(&waiting), "{approved}");
        assert_eq!(approved["sets"], json!([]));
        let merge = w.record(n).approved.unwrap().merge.unwrap();
        assert_eq!(approved["merge_commit"].as_str(), Some(merge.as_str()));
        assert_eq!(approved["merged"], false);
        let main = w.main().await;
        assert_eq!(
            approved["github"],
            json!({"merged": false, "base_tip": main})
        );
    }

    let plans = FakePlans::new();
    let set = run(&w, &started(&w), &plans).await.unwrap();
    published(&w, n).await;
    let (code, planned) = status(&w, AGENT, n).await;
    assert_eq!(code, 200, "{planned}");
    let shown = [("network", "planned"), ("app", "waiting_for_upstream")];
    assert_eq!(states(&planned), pairs(&shown), "{planned}");
    assert_eq!(planned["roots"][0]["set"].as_str(), Some(set.as_str()));
    assert_eq!(
        planned["sets"],
        json!([{"id": set, "state": "to_apply", "roots": ["network"]}])
    );
}
