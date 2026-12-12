//! Check both adapters against their current and previous recordings.
//!
//! Compare current record formats, read both versions and destroy each recorded
//! staging after expiry using its stored data.
//!
//! See `engineering/release.md#upgrade-checks`.

mod form;
mod gcp;
mod local;
mod rules;
mod tree;

use std::path::Path;

use form::{differences, read};
use tree::{Adapter, Files, VERSION, dir, files, make, read_by, records};

/// The staging a recording leaves live.
const KEPT: &str = "kept";

/// Set by `mise run record`: the scenario's data replaces the recording of
/// the code's version, which it is else compared with.
const RECORD: &str = "SANDCASTLE_RECORD";

/// What a record holds none of: the tokens of the doubles' accounts,
/// installations and identities, their secrets, and a private key.
const SECRETS: [&str; 11] = [
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "ya29.",
    "eyJ",
    "PRIVATE KEY",
    "fakecode_",
    "app secret",
    "webhook secret",
    "signing key",
];

/// Include an outstanding claim alongside the successful index entries.
fn unfinished(
    store: &dyn sandcastle_core::store::Store,
    builder: &dyn sandcastle_core::providers::Builder,
) {
    use sandcastle_core::{
        builds,
        config::Output,
        staging::{BuildRef, incarnation},
    };
    let key = builds::builds_key(&incarnation(KEPT, 1), &"a".repeat(64));
    let claim = builds::Entry::Claimed {
        owner: builder.selected(Output::Image, None).unwrap().owner(),
        dispatched: true,
        run_id: Some(42),
        execution: "ended".into(),
        attempt: "a".repeat(32),
        from: BuildRef {
            name: KEPT.into(),
            seq: 1,
        },
        output: Output::Image,
    };
    builds::write(store, &key, &claim, 0).unwrap().unwrap();
}

async fn scenario(adapter: Adapter) -> Files {
    match adapter {
        Adapter::Local => local::scenario().await,
        Adapter::Gcp => gcp::scenario().await,
    }
}

/// What is wrong with the recording of `version` on `adapter` in `tree`
/// beside `written`, which the code of that version wrote.
fn compared(tree: &Path, version: &str, adapter: Adapter, written: &Files) -> Vec<String> {
    let fresh = tempfile::tempdir().unwrap();
    tree::write(fresh.path(), written);
    let form = |dir: &Path| read(&records(dir, adapter)).unwrap_or_else(|e| panic!("{e:#?}"));
    let recorded = form(&dir(tree, version, adapter));
    differences(version, adapter, &recorded, &form(fresh.path()))
}

async fn recorded(adapter: Adapter) {
    let written = scenario(adapter).await;
    let tree = tree::tree();
    if std::env::var_os(RECORD).is_some() {
        make(&tree, VERSION, adapter, &written);
    }
    let found = compared(&tree, VERSION, adapter, &written);
    assert!(found.is_empty(), "{found:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_code_writes_what_its_recording_holds_locally() {
    recorded(Adapter::Local).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_code_writes_what_its_recording_holds_on_gcp() {
    recorded(Adapter::Gcp).await;
}

#[test]
fn the_code_reads_every_record_of_its_version_and_the_previous_release() {
    for version in read_by(&tree::tree(), VERSION) {
        for adapter in Adapter::ALL {
            let records = records(&dir(&tree::tree(), &version, adapter), adapter);
            assert!(!records.is_empty(), "{version} {adapter:?}");
            read(&records).unwrap_or_else(|e| panic!("{version} {adapter:?}: {e:#?}"));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_staging_of_a_release_outlives_the_upgrade_locally() {
    for version in read_by(&tree::tree(), VERSION) {
        local::outlives(&dir(&tree::tree(), &version, Adapter::Local)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_staging_of_a_release_outlives_the_upgrade_on_gcp() {
    for version in read_by(&tree::tree(), VERSION) {
        gcp::outlives(&dir(&tree::tree(), &version, Adapter::Gcp)).await;
    }
}

#[test]
fn no_recording_holds_a_secret() {
    for (path, bytes) in files(&tree::tree()) {
        let text = String::from_utf8_lossy(&bytes);
        for secret in SECRETS {
            assert!(!text.contains(secret), "{path} holds {secret}");
        }
    }
}
