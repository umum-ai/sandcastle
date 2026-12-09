//! The config's `build_secrets` on the local adapter (PRD §9.3, §12): a
//! service's build gets each secret its `build.secrets` names as a
//! `BuildKit` secret of its `buildx` build, read from the instance's env
//! file when the build runs, in the build process's environment alone; the
//! output kept has each value replaced; the key holds none; a value changed
//! alone reuses the build; a name the env file lost fails `build`.

use crate::common;

use common::{BASE, Harness, assets_config, block};
use sandcastle_core::{
    process::Cmd,
    staging::{ResultBlock, Status},
};
use serde_json::json;

/// The value of `pkg_token` in the env file.
const VALUE: &str = "pkg-t0ken-kept-nowhere";
/// The second build secret's value.
const OTHER: &str = "npm-t0ken-kept-nowhere";

/// The test config with `build_secrets` `mapping` (the YAML flow map's
/// entries), the service `svc` building with the secrets `ids`.
fn config(base: &str, svc: &str, ids: &str, mapping: &str) -> String {
    let base = base.replace("{instance}", "test");
    let line = "\nrepos: [";
    let entry = format!("{svc}: {{repo: demo/{svc}, build: {{");
    assert!(base.contains(line) && base.contains(&entry), "{base}");
    let base = base.replacen(line, &format!("\nbuild_secrets: {{{mapping}}}{line}"), 1);
    base.replacen(&entry, &format!("{entry}secrets: [{ids}], "), 1)
}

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

/// No argument of `cmd` holds `value`, and its environment does.
fn in_environment_alone(cmd: &Cmd, value: &str) {
    assert!(
        cmd.args.iter().all(|a| !a.contains(value)),
        "{:?}",
        cmd.args
    );
    assert!(cmd.env.values().any(|v| v == value));
}

/// The full output behind `link` (a build's is relative to the instance).
async fn full(h: &Harness, link: &str) -> String {
    let link = if link.starts_with('/') {
        format!("{BASE}{link}")
    } else {
        link.to_owned()
    };
    let (status, _, body) = h.open(&link).await;
    assert_eq!(status, 200, "{link}");
    body
}

/// Creates `demo` with `overrides` and runs its execution to its end.
async fn run(h: &Harness, overrides: serde_json::Value) -> ResultBlock {
    let handle = h.create("demo", overrides).await.unwrap();
    h.run("demo", handle["seq"].as_u64().unwrap()).await
}

/// Nothing Sandcastle answers of `demo` or keeps holds `value`.
async fn kept_nowhere(h: &Harness, value: &str) {
    let shown = h.get("demo").await.unwrap().to_string();
    assert!(!shown.contains(value), "{shown}");
    assert_eq!(holding(h, value), [] as [String; 0]);
}

/// Criterion 1: the build gets `pkg_token` as `--secret
/// id=pkg_token,env=<var>`, its value in the process's environment alone;
/// its printed value is replaced in the linked log; no record, event,
/// reply, bundle or link holds it. A failed build's log and excerpt have it
/// replaced too, and so does an asset build's, which gets the same mount.
#[tokio::test]
async fn build_secrets_local_reach_the_build_alone() {
    let config = config(common::CONFIG, "hello", "pkg_token", "pkg_token: demo-pkg");
    let h = Harness::with_buildx("test", &config);
    h.write_env_file(&format!("demo-pkg={VALUE}\n"));
    *h.buildx.prints.lock().unwrap() = true;
    let created = h.ready("demo", json!({})).await;
    assert_eq!(created.status, Status::Ready, "{:?}", created.error);
    let builds = h.buildx.builds();
    let hello = builds
        .iter()
        .find(|c| c.args.iter().any(|a| a.starts_with("--secret")))
        .unwrap();
    let at = hello.args.iter().position(|a| a == "--secret").unwrap();
    assert_eq!(
        hello.args[at + 1],
        "id=pkg_token,env=SANDCASTLE_BUILD_SECRET_0"
    );
    in_environment_alone(hello, VALUE);
    // web names no build secret: its build gets none
    assert_eq!(builds.iter().filter(|c| c.env.is_empty()).count(), 1);
    let log = full(&h, &created.builds["hello"].link).await;
    assert!(log.contains("#4 echo [build secret]"), "{log}");
    assert!(!log.contains(VALUE), "{log}");
    kept_nowhere(&h, VALUE).await;

    // a failed build prints it too
    *h.builder.fail.lock().unwrap() = Some("#3 ERROR: exit code 1\n".into());
    let failed = run(&h, json!({"hello": "feature"})).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.step, "build", "{error:?}");
    assert!(
        error.excerpt.contains("[build secret]"),
        "{}",
        error.excerpt
    );
    for shown in [error.excerpt.clone(), full(&h, &error.links[0]).await] {
        assert!(!shown.contains(VALUE), "{shown}");
    }
    in_environment_alone(h.buildx.builds().last().unwrap(), VALUE);
    kept_nowhere(&h, VALUE).await;
}

/// The asset export of `buildx` gets the same mount, and its kept output
/// the same replacement.
#[tokio::test]
async fn build_secrets_local_mount_the_asset_export() {
    let config = config(
        &assets_config("{}"),
        "site",
        "pkg_token",
        "pkg_token: demo-pkg",
    );
    let h = Harness::with_buildx("test", &config);
    h.write_env_file(&format!("demo-pkg={VALUE}\n"));
    *h.buildx.prints.lock().unwrap() = true;
    let created = h.ready("demo", json!({})).await;
    assert_eq!(created.status, Status::Ready, "{:?}", created.error);
    let builds = h.buildx.builds();
    let site = builds.iter().find(|c| c.args.contains(&"--output".into()));
    let site = site.unwrap();
    assert!(
        site.args
            .contains(&"id=pkg_token,env=SANDCASTLE_BUILD_SECRET_0".into())
    );
    in_environment_alone(site, VALUE);
    let log = full(&h, &created.builds["site"].link).await;
    assert!(
        !log.contains(VALUE) && log.contains("[build secret]"),
        "{log}"
    );
    kept_nowhere(&h, VALUE).await;
}

/// Criterion 4: when only a secret's value changes, an update of the same
/// staging hits the build index: no new build runs.
#[tokio::test]
async fn build_secrets_reuse_when_only_a_value_changes() {
    let config = config(common::CONFIG, "hello", "pkg_token", "pkg_token: demo-pkg");
    let h = Harness::with_buildx("test", &config);
    h.write_env_file("demo-pkg=one\n");
    let created = h.ready("demo", json!({})).await;
    assert_eq!(created.status, Status::Ready, "{:?}", created.error);
    let built = h.buildx.builds().len();
    h.write_env_file("demo-pkg=two\n");
    let updated = h.ready("demo", json!({})).await;
    assert_eq!(updated.status, Status::Ready, "{:?}", updated.error);
    assert_eq!(h.buildx.builds().len(), built);
    assert!(!updated.builds["hello"].built);
    assert_eq!(
        updated.builds["hello"].digest,
        created.builds["hello"].digest
    );
}

/// Criterion 6: with two build secrets approved and reached, a build whose
/// second source the env file has lost fails `build` naming that source,
/// with no value; `buildx` never runs.
#[tokio::test]
async fn build_secrets_failures_name_the_lost_source() {
    let mapping = "pkg_token: demo-pkg, npm_token: demo-npm";
    let config = config(common::CONFIG, "hello", "pkg_token, npm_token", mapping);
    let h = Harness::with_buildx("test", &config);
    h.write_env_file(&format!("demo-pkg={VALUE}\ndemo-npm={OTHER}\n"));
    let created = h.ready("demo", json!({})).await;
    assert_eq!(created.status, Status::Ready, "{:?}", created.error);
    let before = h.buildx.builds().len();

    h.write_env_file(&format!("demo-pkg={VALUE}\n"));
    let failed = run(&h, json!({"hello": "feature"})).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.step, "build", "{error:?}");
    assert!(error.message.contains("demo-npm"), "{}", error.message);
    let shown = block(h.get("demo").await.unwrap()).error.unwrap();
    for value in [VALUE, OTHER] {
        assert!(!format!("{shown:?}").contains(value));
        assert_eq!(holding(&h, value), [] as [String; 0]);
    }
    assert_eq!(h.buildx.builds().len(), before);
}

/// A value the replacing marker holds (`build secret` in `[build secret]`)
/// is replaced by nothing: a success's linked log, a failure's log and
/// excerpt, and the replies on the commands' basis hold none of it.
#[tokio::test]
async fn build_secrets_local_replace_a_value_the_marker_holds() {
    const HELD: &str = "build secret";
    let config = config(common::CONFIG, "hello", "pkg_token", "pkg_token: demo-pkg");
    let h = Harness::with_buildx("test", &config);
    h.write_env_file(&format!("demo-pkg={HELD}\n"));
    *h.buildx.prints.lock().unwrap() = true;
    h.github
        .issues
        .lock()
        .unwrap()
        .insert(("demo/hello".into(), 1));
    h.comments.permit("demo/hello", "demo-agent", "read");
    let command = |id: &str, overrides| json!({"basis": "demo/hello#1", "overrides": overrides, "request_id": id});
    let created = h.call("create_staging", command("m1", json!({}))).await;
    let created = h
        .run("hello-1", created.unwrap()["seq"].as_u64().unwrap())
        .await;
    assert_eq!(created.status, Status::Ready, "{:?}", created.error);
    let log = full(&h, &created.builds["hello"].link).await;
    assert!(log.contains("#4 echo \n"), "{log}");

    *h.builder.fail.lock().unwrap() = Some("#3 ERROR: exit code 1\n".into());
    let failed = command("m2", json!({"hello": "feature"}));
    let failed = h.call("create_staging", failed).await;
    let failed = h
        .run("hello-1", failed.unwrap()["seq"].as_u64().unwrap())
        .await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.step, "build", "{error:?}");
    assert!(error.excerpt.ends_with("#4 echo"), "{}", error.excerpt);
    h.ops.publish().await;
    let replies = h.comments.on("demo/hello", 1);
    assert_eq!(replies.len(), 2, "{replies:#?}");
    let mut shown: Vec<String> = replies.into_iter().map(|c| c.body).collect();
    shown.extend([log, error.excerpt.clone(), full(&h, &error.links[0]).await]);
    shown.push(h.get("hello-1").await.unwrap().to_string());
    for shown in shown {
        assert!(!shown.contains(HELD), "{shown}");
    }
    assert_eq!(holding(&h, HELD), [] as [String; 0]);
}
