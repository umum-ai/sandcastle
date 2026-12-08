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

/// What a shell running `import` now gives the `IaC` binary as
/// `TF_VAR_key`, a binary printing it in the shipped one's place: what it
/// printed (once for `init`, once for `import`), whether the command
/// succeeded, and its error output.
fn import_now(h: &Harness, import: &str) -> (String, bool, String) {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("prints-key");
    std::fs::write(&binary, "#!/bin/sh\nprintf '%s\\n' \"$TF_VAR_key\"\n").unwrap();
    std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o755)).unwrap();
    let shipped = h.shipped().display().to_string();
    assert!(import.contains(&shipped), "{import}");
    let import = import.replace(&shipped, &binary.display().to_string());
    let out = std::process::Command::new("sh")
        .args(["-c", &import])
        .output()
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (text(out.stdout), out.status.success(), text(out.stderr))
}

/// A staging created, updated into a container outside its state (an
/// import command shown) and destroyed with its env secret mapped: the
/// value reached each `IaC` run, and no record, event, `attention`,
/// import command or result block holds it, while it exists and after its
/// destroy; the bundle names the secret, and the import command, run after
/// the value changed, gives the `IaC` binary the current one, and run after
/// the secret is gone fails naming it, running none.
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
    assert!(
        import.contains(&h.env_file().display().to_string()),
        "{import}"
    );
    h.write_env_file(&format!("demo-key={VALUE}-changed\n"));
    let changed = format!("{VALUE}-changed\n");
    let (out, ok, _) = import_now(&h, &import);
    assert_eq!((out, ok), (changed.repeat(2), true));
    // the entry gone: the import fails naming the secret, no `IaC` run
    h.write_env_file("other=1\n");
    let (out, ok, err) = import_now(&h, &import);
    assert_eq!((out.as_str(), ok), ("", false));
    assert!(err.contains("the secret demo-key is not in"), "{err}");
    h.write_env_file(&format!("demo-key={VALUE}\n"));

    let bundles = holding(&h, "\"env_secrets\":{\"TF_VAR_key\":\"demo-key\"}");
    assert!(
        bundles.iter().all(|k| k.starts_with("bundles/")),
        "{bundles:?}"
    );
    assert_ne!(bundles.len(), 0);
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
