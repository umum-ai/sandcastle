//! A create receives access to the configured repositories. A destroy
//! needs none. A newer seq that requires broader access gets a fresh start.
//! Keep the builder's own log URL and give the stack its image reference
//! and keep the same reference in the bundle and index.

use crate::common;

use axum::{body::Body, http::Request};
use common::{BASE, CONFIG, Harness, TOKEN};
use sandcastle_core::{builds::Entry, bundles::Bundle, staging::Status};
use serde_json::{Value, json};

/// The repositories of [`CONFIG`].
const REPOS: [&str; 4] = ["demo/infra", "demo/hello", "demo/web", "demo/site"];

/// Cloud Build's own link to a build's log.
const LINK: &str = "https://console.cloud.google.com/cloud-build/builds;region=r/b1?project=p";

/// The repositories each start was given, in order.
fn repos(h: &Harness) -> Vec<Vec<String>> {
    h.executor.repos.lock().unwrap().clone()
}

fn journal(h: &Harness, name: &str) -> Value {
    let record = &h.store.dump()[&format!("journal/{name}")];
    serde_json::from_slice(&record.value).unwrap()
}

/// `GET path` over REST as demo-agent: the JSON answer.
async fn rest(h: &Harness, path: &str) -> Value {
    let request = Request::get(path)
        .header("authorization", format!("Bearer {}", *TOKEN))
        .body(Body::empty())
        .unwrap();
    let (status, body) = h.send(request).await;
    assert_eq!(status, 200, "{body}");
    serde_json::from_str(&body).unwrap()
}

/// Every link of a JSON answer (`link` and `links` fields, at any depth).
fn links(value: &Value) -> Vec<String> {
    match value {
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, v)| match (key.as_str(), v) {
                ("link", Value::String(link)) => vec![link.clone()],
                ("links", Value::Array(all)) => {
                    all.iter().map(|l| l.as_str().unwrap().to_owned()).collect()
                }
                _ => links(v),
            })
            .collect(),
        Value::Array(all) => all.iter().flat_map(links).collect(),
        _ => vec![],
    }
}

#[tokio::test]
async fn a_create_starts_with_the_configs_repositories_and_a_destroy_with_none() {
    let h = Harness::new();
    h.ready("demo", json!({})).await;
    assert_eq!(repos(&h), [REPOS.map(String::from).to_vec()]);
    h.destroyed("demo").await;
    assert_eq!(repos(&h).len(), 2);
    assert!(repos(&h)[1].is_empty(), "{:?}", repos(&h));
}

#[tokio::test]
async fn an_execution_whose_access_does_not_cover_the_newer_seq_hands_it_to_a_start_of_its_own() {
    let h = Harness::new();
    let created = h.create("demo", json!({})).await.unwrap();
    assert_eq!(created["seq"], 1);
    let id = h.executor.last("demo");
    // seq 2 is admitted under a config with one more repository, while the
    // execution of seq 1 has not run yet: its token covers seq 1's alone
    let more = CONFIG.replace("demo/site]", "demo/site, demo/extra]");
    h.reconfigure(&more);
    let updated = h.create("demo", json!({"hello": "feature"})).await.unwrap();
    assert_eq!(updated["seq"], 2);
    assert_eq!(h.executor.starts().len(), 1);
    *h.github.covered.lock().unwrap() = Some(REPOS.map(String::from).to_vec());

    let result = h.converge_as(&id).run("demo", 1).await.unwrap();
    h.executor.kill(&id);
    assert_eq!((result.seq, result.status), (2, Status::Converging));
    let record = journal(&h, "demo");
    assert_eq!(record["lease"], Value::Null, "{record}");
    assert!(h.builder.builds.lock().unwrap().is_empty());
    for seq in [1, 2] {
        let logs = h.logs("demo", seq).await.unwrap();
        let events = logs["events"].as_array().unwrap();
        assert!(events.iter().all(|e| e["event"] != "dead_holder"), "{logs}");
    }

    // the next pass launches start 1 of seq 2, with its own repositories
    *h.github.covered.lock().unwrap() = None;
    sandcastle_server::reconcile(&h.ops).await;
    assert_eq!(h.executor.starts().last().unwrap(), &("demo".into(), 2));
    let mut wanted = REPOS.map(String::from).to_vec();
    wanted.push("demo/extra".into());
    assert_eq!(repos(&h).last().unwrap(), &wanted);
    let record = journal(&h, "demo");
    assert_eq!(
        (&record["lease"]["seq"], &record["lease"]["start"]),
        (&json!(2), &json!(1))
    );
    let result = h.run("demo", 2).await;
    assert_eq!(result.status, Status::Ready, "{:?}", result.error);
}

#[tokio::test]
async fn a_builders_own_link_is_shown_as_it_is_and_a_kept_output_under_the_public_url() {
    let h = Harness::new();
    *h.builder.link.lock().unwrap() = Some(LINK.into());
    h.ready("demo", json!({})).await;
    let shown = h.get("demo").await.unwrap();
    assert_eq!(shown["builds"]["hello"]["link"], LINK, "{shown}");
    let got = rest(&h, "/v1/stagings/demo").await;
    assert_eq!(got["builds"]["hello"]["link"], LINK, "{got}");
    let logs = rest(&h, "/v1/stagings/demo/logs?seq=1").await;
    let all = links(&logs);
    assert!(all.iter().any(|l| l == LINK), "{logs}");
    let kept: Vec<_> = all.iter().filter(|l| l.as_str() != LINK).collect();
    assert!(!kept.is_empty(), "{logs}");
    for link in kept {
        assert!(link.starts_with(&format!("{BASE}/logs/demo/1/")), "{link}");
        assert_eq!(h.open(link).await.0, 200, "{link}");
    }
}

#[tokio::test]
async fn the_stack_bundle_and_index_keep_the_same_immutable_reference() {
    let h = Harness::new();
    *h.builder.images.lock().unwrap() = Some("repo/build".into());
    let result = h.ready("demo", json!({})).await;
    let digest = &result.builds["hello"].digest;
    assert!(digest.starts_with("sha256:"), "{digest}");
    let applies = h.iac.applies.lock().unwrap().clone();
    let images = &applies[0].request.inputs.images;
    assert_eq!(images["hello"], format!("repo/build@{digest}"));
    let dump = h.store.dump();
    let bundles: Vec<Bundle> = dump
        .iter()
        .filter(|(k, _)| k.starts_with("bundles/"))
        .map(|(_, v)| serde_json::from_slice(&v.value).unwrap())
        .collect();
    assert_eq!(bundles.len(), 1);
    assert_eq!(bundles[0].inputs.images["hello"], images["hello"]);
    let built = dump.iter().filter(|(k, _)| k.starts_with("builds/")).any(|(_, v)| {
        matches!(serde_json::from_slice(&v.value).unwrap(), Entry::Built { digest: d, reference: Some(r), .. } if d == *digest && r == images["hello"])
    });
    assert!(built, "no index entry holds {digest}");
}
