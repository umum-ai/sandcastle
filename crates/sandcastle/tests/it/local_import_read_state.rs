//! `sandcastle import` on the local adapter with a bundle's `read_state`
//! (PRD §12, criteria 6–8): it judges and reads each state again, gives the
//! `IaC` binary the run-local files of its outputs only, refuses a source
//! made writable since the approval before any command, and leaves every
//! listed state as it was.

use std::{os::unix::fs::PermissionsExt, path::Path, sync::Arc};

use sandcastle::local::import::Import;
use sandcastle_core::{binaries::Binaries, staging::Status};
use sandcastle_iac::Tofu;
use sandcastle_local::env_file::EnvFile;
use serde_json::{Value, json};

use crate::{
    common::{CONFIG, Harness, SETTINGS_PATH, processes::shared_states, serve_config},
    local_import::{Recorder, flag},
};

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// A state of format version 4 with the output `greeting` `value`.
fn state(value: &str) -> Vec<u8> {
    let state = json!({"version": 4, "terraform_version": "1.13.11", "serial": 1, "lineage": "l",
        "outputs": {"greeting": {"value": value, "type": "string"}}, "resources": []});
    serde_json::to_vec(&state).unwrap()
}

/// The state `file` of the read-only `dir` written anew with `value`.
fn rewrite(dir: &Path, file: &Path, value: &str) {
    chmod(dir, 0o755);
    std::fs::remove_file(file).unwrap();
    std::fs::write(file, state(value)).unwrap();
    chmod(file, 0o444);
    chmod(dir, 0o555);
}

#[tokio::test]
async fn read_state_import_local() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("shared");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("a.tfstate");
    std::fs::write(&file, state("one")).unwrap();
    chmod(&file, 0o444);
    chmod(&dir, 0o555);
    let source = file.display().to_string();
    // a second, with its lock, under the import's own directory, where an
    // earlier import wrote its copies: read-only when approved
    let clean = tempfile::tempdir().unwrap();
    let under = clean.path().join("read_state");
    std::fs::create_dir(&under).unwrap();
    let (inner, lock) = (under.join("b.tfstate"), under.join(".b.tfstate.lock.info"));
    std::fs::write(&inner, state("inner")).unwrap();
    std::fs::write(&lock, b"{}").unwrap();
    for f in [&inner, &lock] {
        chmod(f, 0o444);
    }
    chmod(&under, 0o555);
    let second = inner.display().to_string();
    let mut h = Harness::new();
    h.list_states(&[&source, &second]);
    let config = CONFIG.replace("{instance}", "test").replacen(
        "\nrepos: [",
        &format!("\nread_state: [{source:?}, {second:?}]\nrepos: ["),
        1,
    );
    serve_config(&h.github, &*h.store, &h.settings, &config);
    h.create("demo", json!({})).await.unwrap();
    assert_eq!(h.run("demo", 1).await.status, Status::Ready);
    h.iac.state_rm("demo", "docker_container.web");
    let handle = h.create("demo", json!({"web": "feature"})).await.unwrap();
    let result = h.run("demo", handle["seq"].as_u64().unwrap()).await;
    assert_eq!(result.status, Status::NeedsAttention, "{:?}", result.error);
    let outside = &result.attention.as_ref().unwrap().resources[0];
    let command = &outside.import;
    assert!(!command.contains(&source), "{command}");
    assert!(!command.contains(&second), "{command}");

    rewrite(&dir, &file, "two");
    let before = std::fs::read(&file).unwrap();
    let launcher = Arc::new(Recorder::default());
    let import = Import {
        store: h.store.clone(),
        secrets: Arc::new(EnvFile { path: h.env_file() }),
        states: shared_states(&h.settings, h.data.path()),
        registry: h.registry.clone(),
        builder: h.builder.clone(),
        binaries: Binaries {
            dir: h.data.path().join("iac"),
            source: h.settings.iac_releases.clone(),
            terraform_source: h.settings.terraform_releases.clone(),
            platform: "linux_amd64".into(),
            shipped: Some(h.shipped()),
            fetch: h.releases.clone(),
            clock: h.clock.clone(),
        },
        tofu: Tofu {
            launcher: launcher.clone(),
            state_dir: h.iac.state_dir.clone(),
            plugin_cache: h.data.path().join("plugins"),
            settings: SETTINGS_PATH.into(),
        },
    };
    let (name, bundle) = (flag(command, "name"), flag(command, "bundle"));
    import
        .run(
            &name,
            &bundle,
            "docker_container.stray",
            &outside.id,
            clean.path(),
        )
        .await
        .unwrap();
    let ran = launcher.0.lock().unwrap().clone();
    assert_eq!(ran.len(), 2);
    for cmd in &ran {
        let words = format!("{:?} {:?}", cmd.args, cmd.env);
        assert!(
            !words.contains(&source) && !words.contains(&second),
            "{words}"
        );
        let paths: Vec<String> = serde_json::from_str(&cmd.env["TF_VAR_read_state"]).unwrap();
        assert_eq!(paths.len(), 2, "{paths:?}");
        for (path, value) in paths.iter().zip(["two", "inner"]) {
            // a new directory beside the one holding the listed state
            assert!(Path::new(path).starts_with(clean.path().join("read_state-1")));
            let read: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(read["outputs"]["greeting"]["value"], value);
            assert_eq!(read["resources"], json!([]));
        }
    }
    let (inner_before, lock_before) = (
        std::fs::read(&inner).unwrap(),
        std::fs::read(&lock).unwrap(),
    );

    // the import's own directory made writable since: refused, naming the
    // state in it, before anything under it is removed or any command runs
    chmod(&under, 0o755);
    let refused = import.run(
        &name,
        &bundle,
        "docker_container.stray",
        &outside.id,
        clean.path(),
    );
    let refused = format!("{:#}", refused.await.unwrap_err());
    let named = format!(
        "the listed state {second} cannot be read: refused: {second} overlaps what a run could write"
    );
    assert!(refused.starts_with(&named), "{refused}");
    assert_eq!(launcher.0.lock().unwrap().len(), 2);
    assert_eq!(std::fs::read(&inner).unwrap(), inner_before);
    assert_eq!(std::fs::read(&lock).unwrap(), lock_before);
    chmod(&under, 0o555);

    // made writable since: refused, naming it, before any command
    chmod(&file, 0o644);
    let refused = import.run(
        &name,
        &bundle,
        "docker_container.stray",
        &outside.id,
        clean.path(),
    );
    let refused = format!("{:#}", refused.await.unwrap_err());
    let named = format!(
        "the listed state {source} cannot be read: refused: {source} overlaps what a run could write"
    );
    assert!(refused.starts_with(&named), "{refused}");
    assert_eq!(launcher.0.lock().unwrap().len(), 2);
    chmod(&file, 0o444);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let entries = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name());
    assert_eq!(entries.collect::<Vec<_>>(), ["a.tfstate"]);
    chmod(&dir, 0o755);
    chmod(&under, 0o755);
}
