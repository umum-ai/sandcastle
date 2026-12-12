//! On the local adapter, `sandcastle import` rechecks every `read_state`
//! source in the bundle before running any command. A source that became
//! writable since approval must stop the import. The `IaC` binary sees only
//! run-local copies of the outputs. The original files stay unchanged.

use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
};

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

/// The import of `h`'s instance, its binary's commands recorded by
/// `launcher`.
fn import_of(h: &Harness, launcher: &Arc<Recorder>) -> Import {
    Import {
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
            clock: h.clock.clone(),
            launcher: launcher.clone(),
            state_dir: h.iac.state_dir.clone(),
            plugin_cache: h.data.path().join("plugins"),
            settings: SETTINGS_PATH.into(),
            left_locks: None,
        },
    }
}

/// Asserts `error` refuses `source` as an overlap, naming it.
fn overlap(error: &anyhow::Error, source: &str) {
    let refused = format!("{error:#}");
    let named = format!(
        "the listed state {source} cannot be read: refused: {source} overlaps what a run could write"
    );
    assert!(refused.starts_with(&named), "{refused}");
}

/// A listed state `b.tfstate` and its lock, read-only, in the read-only
/// `import/read_state` of `import_dir`, where an earlier import wrote its
/// copies: the directory, the state and the lock.
fn under_import(import_dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let under = import_dir.join("import").join("read_state");
    std::fs::create_dir_all(&under).unwrap();
    let (inner, lock) = (under.join("b.tfstate"), under.join(".b.tfstate.lock.info"));
    std::fs::write(&inner, state("inner")).unwrap();
    std::fs::write(&lock, b"{}").unwrap();
    for f in [&inner, &lock] {
        chmod(f, 0o444);
    }
    chmod(&under, 0o555);
    (under, inner, lock)
}

/// A listed state `c.tfstate` and its lock, read-only, in the read-only
/// `linked`, reached through the link `import/stack` of `import_dir`, where
/// an earlier import materialised its bundle: the listed path.
fn behind_link(import_dir: &Path, linked: &Path) -> PathBuf {
    std::fs::create_dir(linked).unwrap();
    let (file, lock) = (
        linked.join("c.tfstate"),
        linked.join(".c.tfstate.lock.info"),
    );
    std::fs::write(&file, state("linked")).unwrap();
    std::fs::write(&lock, b"{}").unwrap();
    for f in [&file, &lock] {
        chmod(f, 0o444);
    }
    chmod(linked, 0o555);
    let link = import_dir.join("import").join("stack");
    std::os::unix::fs::symlink(linked, &link).unwrap();
    link.join("c.tfstate")
}

/// Asserts the earlier import's `stack` of `import_dir`, a link to the
/// directory `linked` of `root` holding the listed state `listed`, is
/// neither cleared nor written through.
fn unchanged_behind_link(import_dir: &Path, root: &Path, listed: &Path) {
    let linked = root.join("linked");
    let link = import_dir.join("import").join("stack");
    assert_eq!(std::fs::read_link(link).unwrap(), linked);
    assert_eq!(std::fs::read(listed).unwrap(), state("linked"));
    let mut names: Vec<_> = std::fs::read_dir(&linked)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    assert_eq!(names, [".c.tfstate.lock.info", "c.tfstate"]);
    assert_eq!(
        std::fs::read(linked.join(".c.tfstate.lock.info")).unwrap(),
        b"{}"
    );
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
    let clean = tempfile::tempdir().unwrap();
    let (under, inner, lock) = under_import(clean.path());
    let second = inner.display().to_string();
    let listed = behind_link(clean.path(), &root.path().join("linked"));
    let third = listed.display().to_string();
    let mut h = Harness::new();
    h.list_states(&[&source, &second, &third]);
    let config = CONFIG.replace("{instance}", "test").replacen(
        "\nrepos: [",
        &format!("\nread_state: [{source:?}, {second:?}, {third:?}]\nrepos: ["),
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
    assert!(
        [&source, &second, &third]
            .iter()
            .all(|s| !command.contains(s.as_str())),
        "{command}"
    );

    rewrite(&dir, &file, "two");
    let before = std::fs::read(&file).unwrap();
    let launcher = Arc::new(Recorder::default());
    let import = import_of(&h, &launcher);
    let (name, bundle) = (flag(command, "name"), flag(command, "bundle"));
    let run = || {
        import.run(
            &name,
            &bundle,
            "docker_container.stray",
            &outside.id,
            clean.path(),
        )
    };
    run().await.unwrap();
    let ran = launcher.0.lock().unwrap().clone();
    assert_eq!(ran.len(), 2);
    for cmd in &ran {
        let words = format!("{:?} {:?}", cmd.args, cmd.env);
        assert!(
            [&source, &second, &third]
                .iter()
                .all(|s| !words.contains(s.as_str())),
            "{words}"
        );
        let paths: Vec<String> = serde_json::from_str(&cmd.env["TF_VAR_read_state"]).unwrap();
        assert_eq!(paths.len(), 3, "{paths:?}");
        for (path, value) in paths.iter().zip(["two", "inner", "linked"]) {
            // a new workspace beside the earlier import's, which holds two
            // of the listed states
            let fresh = clean.path().join("import-1").join("read_state");
            assert!(Path::new(path).starts_with(fresh), "{path}");
            let read: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(read["outputs"]["greeting"]["value"], value);
            assert_eq!(read["resources"], json!([]));
        }
    }
    let kept = (
        std::fs::read(&inner).unwrap(),
        std::fs::read(&lock).unwrap(),
    );
    unchanged_behind_link(clean.path(), root.path(), &listed);

    // the import's own directory made writable since: refused, naming the
    // state in it, before anything under it is removed or any command runs
    chmod(&under, 0o755);
    overlap(&run().await.unwrap_err(), &second);
    assert_eq!(launcher.0.lock().unwrap().len(), 2);
    let now = (
        std::fs::read(&inner).unwrap(),
        std::fs::read(&lock).unwrap(),
    );
    assert_eq!(now, kept);
    chmod(&under, 0o555);

    // made writable since: refused, naming it, before any command
    chmod(&file, 0o644);
    overlap(&run().await.unwrap_err(), &source);
    assert_eq!(launcher.0.lock().unwrap().len(), 2);
    chmod(&file, 0o444);
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let entries = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name());
    assert_eq!(entries.collect::<Vec<_>>(), ["a.tfstate"]);
    chmod(&dir, 0o755);
    chmod(&under, 0o755);
    chmod(&root.path().join("linked"), 0o755);
}
