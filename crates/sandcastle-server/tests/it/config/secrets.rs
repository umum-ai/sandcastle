//! The config's `env_secrets` on the local adapter (PRD §12): each variable
//! mapped to a secret of the instance's env file, read again for every
//! `IaC` run, checked offline and for its reach on every pass and at
//! approval.

use super::*;

use common::Applied;

/// The test config of instance `test` with `env_secrets` `mapping` (the
/// YAML flow map's entries).
pub(super) fn mapped(config: &str, mapping: &str) -> String {
    let line = "\nrepos: [";
    assert!(config.contains(line));
    config.replacen(line, &format!("\nenv_secrets: {{{mapping}}}{line}"), 1)
}

/// The secret and the value `TF_VAR_key` was given by the run `applied`.
pub(super) fn given(applied: &Applied) -> (String, String) {
    let secret = &applied.request.secrets["TF_VAR_key"];
    (secret.secret.clone(), secret.value.clone())
}

fn last(runs: &std::sync::Mutex<Vec<Applied>>) -> (String, String) {
    given(runs.lock().unwrap().last().expect("a run"))
}

fn pair(secret: &str, value: &str) -> (String, String) {
    (secret.into(), value.into())
}

/// Criterion 1: create, update, the replay of a dead apply, destroy and the
/// TTL's expiry each read the env file again: a value changed after the
/// create is the one each later run sees.
#[tokio::test]
async fn env_secret_reaches_every_run_local() {
    let h = Harness::with_config(
        "test",
        Arc::default(),
        &mapped(&text(CONFIG), "TF_VAR_key: demo-key"),
    );
    h.write_env_file("demo-key=one\n");
    let created = h.ready("demo", json!({})).await;
    assert_eq!(created.status, Status::Ready, "{:?}", created.error);
    assert_eq!(last(&h.iac.applies), pair("demo-key", "one"));
    h.write_env_file("# the stand's\ndemo-key=two\n");
    let updated = h.ready("demo", json!({"web": "feature"})).await;
    assert_eq!(updated.status, Status::Ready, "{:?}", updated.error);
    assert_eq!(last(&h.iac.applies), pair("demo-key", "two"));

    h.create("demo", json!({})).await.unwrap();
    h.crash_at("after-pending", "demo", 3).await;
    h.write_env_file("demo-key=three\n");
    pass(&h.ops).await;
    let replayed = h.run("demo", 3).await;
    assert_eq!(replayed.status, Status::Ready, "{:?}", replayed.error);
    assert_eq!(h.iac.applies.lock().unwrap().len(), 3);
    assert_eq!(last(&h.iac.applies), pair("demo-key", "three"));

    h.write_env_file("demo-key=four\n");
    let destroyed = h.destroyed("demo").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    assert_eq!(last(&h.iac.destroys), pair("demo-key", "four"));

    h.ready("old", json!({})).await;
    h.write_env_file("demo-key=five\n");
    h.advance(TTL + 1);
    pass(&h.ops).await;
    let seq = h.seq("old").await;
    let expired = h.run("old", seq).await;
    assert_eq!(expired.status, Status::Destroyed, "{:?}", expired.error);
    assert_eq!(last(&h.iac.destroys), pair("demo-key", "five"));
}

/// Criterion 3: a replay and a destroy run with their bundle's mapping:
/// after a config mapping the variable to another secret is approved and
/// the original secret's value changes, the dead apply's replay and the
/// destroy give the stack the original secret's new value.
#[tokio::test]
async fn env_secret_follows_its_bundle() {
    let a = mapped(&text(CONFIG), "TF_VAR_key: key-a");
    let h = Harness::with_config("test", Arc::default(), &a);
    h.write_env_file("key-a=a1\nkey-b=b1\n");
    h.ready("demo", json!({})).await;
    h.create("demo", json!({"web": "feature"})).await.unwrap();
    h.crash_at("after-pending", "demo", 2).await;

    let b = mapped(&text(CONFIG), "TF_VAR_key: key-b");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    approve(&h.router, &config_id(b.as_bytes())).await.ok();
    h.write_env_file("key-a=a2\nkey-b=b2\n");
    pass(&h.ops).await;
    let replayed = h.run("demo", 2).await;
    assert_eq!(replayed.status, Status::Ready, "{:?}", replayed.error);
    assert_eq!(last(&h.iac.applies), pair("key-a", "a2"));

    h.write_env_file("key-a=a3\nkey-b=b3\n");
    let destroyed = h.destroyed("demo").await;
    assert_eq!(destroyed.status, Status::Destroyed, "{:?}", destroyed.error);
    assert_eq!(last(&h.iac.destroys), pair("key-a", "a3"));
    // a fresh apply after the approval takes the current config's mapping
    h.ready("demo", json!({})).await;
    assert_eq!(last(&h.iac.applies), pair("key-b", "b3"));
}

/// The pending config's problems, as `GET /v1/config` shows them.
pub(super) async fn problems(h: &Harness) -> Vec<String> {
    let pending = configs(&h.router).await["pending"].clone();
    let problems = pending["problems"].as_array().unwrap().iter();
    problems.map(|p| p.as_str().unwrap().to_owned()).collect()
}

/// Criterion 6: a pending config naming a secret absent from the env file
/// has a problem naming it, never a value, and is refused; the reach is
/// judged again on every pass (the problem goes and comes back while the
/// config's bytes stay) and at approval (a secret restored since the last
/// pass is approved at once).
#[tokio::test]
async fn unreachable_secret_is_a_config_problem() {
    let h = Harness::new();
    h.write_env_file("other=value-of-other\n");
    let b = mapped(&text(CONFIG), "TF_VAR_key: gone");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    let id = config_id(b.as_bytes());
    let env_file = h.env_file().display().to_string();
    let absent = format!(
        "env_secrets.TF_VAR_key: the secret gone is not in the instance's env file {env_file}"
    );
    assert_eq!(problems(&h).await, std::slice::from_ref(&absent));
    let refused = approve(&h.router, &id).await.error(422, "config_problems");
    assert!(refused.contains(&absent), "{refused}");

    h.write_env_file("gone=back-value\n");
    pass(&h.ops).await;
    assert_eq!(problems(&h).await, [] as [String; 0]);
    h.write_env_file("other=value-of-other\n");
    pass(&h.ops).await;
    assert_eq!(problems(&h).await, std::slice::from_ref(&absent));
    let refused = approve(&h.router, &id).await.error(422, "config_problems");
    assert!(!refused.contains("value-of-other"), "{refused}");

    // restored after the last pass: the approval judges it now
    h.write_env_file("gone=back-value\n");
    assert_eq!(problems(&h).await, [absent]);
    approve(&h.router, &id).await.ok();
    assert_eq!(current(&h).id, id);
}

/// Criterion 6, at the promotion: an approval held after it judged the
/// config's reach, while the secret leaves the env file and a pass records
/// it for the same id, judges it again on the newer record once released:
/// refused `config_problems`, the current config unchanged.
#[tokio::test]
async fn a_secret_gone_while_an_approval_waits_refuses_it() {
    let h = Harness::new();
    h.write_env_file("key=value\n");
    let b = mapped(&text(CONFIG), "TF_VAR_key: key");
    push_config(&h.github, &h.settings, &b);
    pass(&h.ops).await;
    let before = current(&h);
    let (reached, release) = h.faults.hold("config-approval-after-read");
    let approval = tokio::spawn({
        let router = h.router.clone();
        let id = config_id(b.as_bytes());
        async move { approve(&router, &id).await }
    });
    reached.await.unwrap();
    h.write_env_file("other=1\n");
    pass(&h.new_ops()).await;
    release.send(()).unwrap();
    let refused = approval.await.unwrap().error(422, "config_problems");
    assert!(refused.contains("the secret key is not in"), "{refused}");
    assert_eq!(current(&h), before);
}

/// Criterion 7: a mapping whose variable may not reach the `IaC` run
/// (`PATH`, or a `TF_VAR_` key that names no variable of a stack), or whose
/// secret is no secret's name, is a problem of the pending config and
/// refused; one of a `TF_VAR_*` (a hyphenated one too) and of
/// `CLOUDFLARE_API_TOKEN` is accepted.
#[tokio::test]
async fn env_secrets_mapping_is_checked() {
    let h = Harness::new();
    h.write_env_file("tf=1\ncf=2\n");
    let bad = mapped(
        &text(CONFIG),
        "PATH: tf, \"TF_VAR_bad=name\": tf, TF_VAR_key: \"not a name\"",
    );
    push_config(&h.github, &h.settings, &bad);
    pass(&h.ops).await;
    let found = problems(&h).await;
    assert_eq!(found.len(), 3, "{found:?}");
    let only = "the IaC run's environment holds only TF_VAR_<name>";
    for (at, var) in [(0, "PATH"), (1, "TF_VAR_bad=name")] {
        let said = format!("env_secrets.{var}: {only}");
        assert!(found[at].starts_with(&said), "{found:?}");
    }
    assert!(found[0].contains("CLOUDFLARE_API_TOKEN"), "{found:?}");
    assert!(
        found[2].starts_with("env_secrets.TF_VAR_key: \"not a name\" is not a secret's name"),
        "{found:?}"
    );
    approve(&h.router, &config_id(bad.as_bytes()))
        .await
        .error(422, "config_problems");

    let malformed = mapped(&text(CONFIG), "TF_VAR_key: [tf]");
    push_config(&h.github, &h.settings, &malformed);
    pass(&h.ops).await;
    let found = problems(&h).await;
    assert!(
        found.len() == 1 && found[0].contains("env_secrets"),
        "{found:?}"
    );
    approve(&h.router, &config_id(malformed.as_bytes()))
        .await
        .error(422, "config_problems");

    let good = mapped(
        &text(CONFIG),
        "TF_VAR_key: tf, TF_VAR_api-key: tf, CLOUDFLARE_API_TOKEN: cf",
    );
    push_config(&h.github, &h.settings, &good);
    pass(&h.ops).await;
    assert_eq!(problems(&h).await, [] as [String; 0]);
    approve(&h.router, &config_id(good.as_bytes())).await.ok();
}

/// Criterion 8: a run whose env secret was removed from the env file after
/// the approval fails at its step, the apply's then the destroy's, naming
/// the secret and its variable, and no `IaC` command of it runs.
#[tokio::test]
async fn unreadable_secret_fails_its_step() {
    let h = Harness::with_config(
        "test",
        Arc::default(),
        &mapped(&text(CONFIG), "TF_VAR_key: demo-key"),
    );
    let seq = h.create("demo", json!({})).await.unwrap()["seq"].as_u64();
    let failed = h.run("demo", seq.unwrap()).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.step, "apply");
    assert!(
        error
            .message
            .contains("the env secret demo-key of TF_VAR_key cannot be read")
            && error.message.contains("cannot be read"),
        "{}",
        error.message
    );
    assert!(h.iac.applies.lock().unwrap().is_empty());

    h.write_env_file("demo-key=present-value\n");
    let ready = h.ready("demo", json!({})).await;
    assert_eq!(ready.status, Status::Ready, "{:?}", ready.error);
    h.write_env_file("other=1\n");
    let seq = h.destroy("demo").await.unwrap()["seq"].as_u64();
    let failed = h.run("demo", seq.unwrap()).await;
    assert_eq!(failed.status, Status::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.step, "destroy");
    assert!(
        error
            .message
            .contains("the secret demo-key is not in the instance's env file"),
        "{}",
        error.message
    );
    assert!(
        !error.message.contains("present-value"),
        "{}",
        error.message
    );
    assert!(h.iac.destroys.lock().unwrap().is_empty());
}
