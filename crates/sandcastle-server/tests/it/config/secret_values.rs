//! No env secret's value in what Sandcastle writes (PRD §12, criterion 5):
//! its Store records (journals, bundles, events, receipts, kept output),
//! `attention` and the import command it names, the result block over MCP
//! and REST.

use super::*;

/// The value of the env secret every test here maps `TF_VAR_key` to.
const VALUE: &str = "s3cr3t-value-kept-nowhere";

/// Every Store record holding `needle`, by key.
fn holding(h: &Harness, needle: &str) -> Vec<String> {
    let store = &*h.store;
    let keys = sandcastle_core::store::Store::list(store, "").unwrap();
    let holds = |key: &String| {
        let record = sandcastle_core::store::Store::get(store, key).unwrap();
        record.is_some_and(|r| String::from_utf8_lossy(&r.value).contains(needle))
    };
    keys.into_iter().filter(holds).collect()
}

/// A staging created, updated into a container outside its state (an
/// import command shown) and destroyed with its env secret mapped: the
/// value reached each `IaC` run, and no record, event, `attention`,
/// import command or result block holds it, while it exists and after its
/// destroy; the bundle names the secret, and the import command names the
/// bundle, which `sandcastle import` reads the secret of again when run
/// (`the_local_import_reads_the_bundles_secrets_again` of the CLI's tests).
#[tokio::test]
async fn env_secret_value_kept_nowhere() {
    let config = secrets::mapped(&text(CONFIG), "TF_VAR_key: demo-key");
    let h = Harness::with_config("test", Arc::default(), &config);
    h.write_env_file(&format!("demo-key={VALUE}\n"));
    let created = h.ready("demo", json!({})).await;
    assert_eq!(created.status, Status::Ready, "{:?}", created.error);
    assert_eq!(secrets::given(&h.iac.applies.lock().unwrap()[0]).1, VALUE);

    h.iac.state_rm("demo", "docker_container.web");
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", handle["seq"].as_u64().unwrap()).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let import = result.attention.as_ref().unwrap().resources[0]
        .import
        .clone();
    assert!(!import.contains(VALUE), "{import}");
    let words: Vec<&str> = import.split_whitespace().collect();
    let bundle = words[words.iter().position(|w| *w == "--bundle").unwrap() + 1];
    assert!(import.starts_with("sandcastle import "), "{import}");

    let bundles = holding(&h, "\"env_secrets\":{\"TF_VAR_key\":\"demo-key\"}");
    assert!(
        bundles.iter().all(|k| k.starts_with("bundles/")),
        "{bundles:?}"
    );
    assert!(bundles.iter().any(|k| k.ends_with(bundle)), "{bundles:?}");
    let mcp = h.get("demo").await.unwrap();
    let (status, rest) = rest_get(&h, "/v1/stagings/demo").await;
    assert_eq!(status, 200);
    for shown in [mcp.to_string(), rest] {
        assert!(!shown.contains(VALUE), "{shown}");
    }
    assert_eq!(holding(&h, VALUE), [] as [String; 0]);

    // the container outside the state removed by hand, then an approver's
    // destroy: the seq needs attention
    assert!(
        h.docker
            .remove_id(&h.docker.id_of("sandcastle_test_demo_web"))
    );
    let approver = token_for(KEY, APPROVER, BASE, 4_000_000_000);
    let destroy = call_as(
        h.router.clone(),
        &approver,
        "destroy_staging",
        json!({"name": "demo"}),
    );
    let seq = destroy.await.unwrap()["seq"].as_u64().unwrap();
    let destroyed = h.run("demo", seq).await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    let last = h.iac.destroys.lock().unwrap().last().cloned().unwrap();
    assert_eq!(secrets::given(&last).1, VALUE);
    assert!(!h.get("demo").await.unwrap().to_string().contains(VALUE));
    assert_eq!(holding(&h, VALUE), [] as [String; 0]);
}

/// `GET path` over REST as demo-agent: its status and body.
async fn rest_get(h: &Harness, path: &str) -> (u16, String) {
    let token = token_for(KEY, "demo-agent", BASE, 4_000_000_000);
    let request = Request::builder()
        .method("GET")
        .uri(path)
        .header("authorization", format!("Bearer {token}"));
    send(h.router.clone(), request.body(Body::empty()).unwrap()).await
}
