//! What holds of the recordings whatever the version: on trees of the
//! test's own, made from the recording of the code's version.

use std::path::Path;

use serde_json::Value;

use super::{
    compared, gcp, local, scenario,
    tree::{self, Adapter, Files, VERSION, dir, files, make, read_by},
};

/// The recording of the code's version on `adapter`.
fn own(adapter: Adapter) -> Files {
    files(&dir(&tree::tree(), VERSION, adapter))
}

/// A tree holding `files` as the recording of `version` on `adapter`.
fn tree_of(version: &str, adapter: Adapter, files: &Files) -> tempfile::TempDir {
    let tree = tempfile::tempdir().unwrap();
    make(tree.path(), version, adapter, files);
    tree
}

async fn two_agree(adapter: Adapter) {
    let (one, two) = (scenario(adapter).await, scenario(adapter).await);
    assert_ne!(one, two, "ids and digests differ");
    let tree = tree_of(VERSION, adapter, &one);
    let found = compared(tree.path(), VERSION, adapter, &two);
    assert!(found.is_empty(), "{found:#?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_recordings_of_unchanged_code_agree_locally() {
    two_agree(Adapter::Local).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_recordings_of_unchanged_code_agree_on_gcp() {
    two_agree(Adapter::Gcp).await;
}

#[test]
fn a_kind_the_recording_lacks_fails_by_name() {
    for adapter in Adapter::ALL {
        let whole = own(adapter);
        let mut lacks = whole.clone();
        lacks.retain(|path, _| !path.starts_with("store/trust/dirs/"));
        let tree = tree_of(VERSION, adapter, &lacks);
        let found = compared(tree.path(), VERSION, adapter, &whole);
        let name = adapter.name();
        let says = format!(
            "recorded/{VERSION}/{name} holds no record of the kind trust/dirs/<directory>: run `mise run record`"
        );
        assert_eq!(found, [says]);
    }
}

/// The local recording with each journal's JSON changed by `change`.
fn changed(change: impl Fn(&mut Value)) -> Files {
    let mut files = own(Adapter::Local);
    for (path, bytes) in &mut files {
        if path.starts_with("store/journal/") {
            let text = String::from_utf8(bytes.clone()).unwrap();
            let (generation, value) = text.split_once('\n').unwrap();
            let mut value = serde_json::from_str(value).unwrap();
            change(&mut value);
            *bytes = format!("{generation}\n{value}").into_bytes();
        }
    }
    files
}

#[test]
fn a_field_added_dropped_or_of_another_type_fails_by_name() {
    let recorded = tree_of(VERSION, Adapter::Local, &own(Adapter::Local));
    let fails = |written: &Files| compared(recorded.path(), VERSION, Adapter::Local, written);
    assert_eq!(fails(&own(Adapter::Local)), [] as [std::string::String; 0]);
    let at = format!("recorded/{VERSION}/local, journal/<name>");
    let more = "the code writes, the recording lacks";
    let less = "the recording has, the code writes no more";
    let run = "run `mise run record`";
    let added = changed(|journal| journal["novel"] = true.into());
    assert_eq!(
        fails(&added),
        [format!("{at}: {more} .novel: boolean: {run}")]
    );
    let dropped = tree_of(VERSION, Adapter::Local, &added);
    let found = compared(
        dropped.path(),
        VERSION,
        Adapter::Local,
        &own(Adapter::Local),
    );
    assert_eq!(found, [format!("{at}: {less} .novel: boolean: {run}")]);
    let typed = tree_of(
        VERSION,
        Adapter::Local,
        &changed(|j| j["novel"] = "1".into()),
    );
    let found = compared(typed.path(), VERSION, Adapter::Local, &added);
    assert_eq!(
        found,
        [
            format!("{at}: {more} .novel: boolean: {run}"),
            format!("{at}: {less} .novel: string: {run}"),
        ]
    );
}

#[test]
fn making_a_recording_leaves_every_other_version_as_it_was() {
    let tree = tree_of("0.0.9", Adapter::Local, &own(Adapter::Local));
    let released = files(&tree.path().join("0.0.9"));
    make(tree.path(), VERSION, Adapter::Local, &own(Adapter::Local));
    // made again, it holds no file of the one before
    let one = Files::from([("store/live".to_owned(), b"1\n{}".to_vec())]);
    make(tree.path(), VERSION, Adapter::Local, &one);
    assert_eq!(files(&tree.path().join("0.0.9")), released);
    assert_eq!(files(&dir(tree.path(), VERSION, Adapter::Local)), one);
}

#[test]
fn the_previous_release_is_the_highest_below_and_none_older_is_read() {
    let tree = tempfile::tempdir().unwrap();
    let reads = |version: &str| read_by(tree.path(), version);
    assert_eq!(reads("0.1.0"), ["0.1.0"]);
    for version in ["0.1.0", "0.2.0", "0.10.0", "1.0.0"] {
        std::fs::create_dir(tree.path().join(version)).unwrap();
    }
    assert_eq!(reads("0.1.0"), ["0.1.0"]);
    assert_eq!(reads("0.11.0"), ["0.10.0", "0.11.0"]);
    assert_eq!(reads("0.10.0"), ["0.2.0", "0.10.0"]);
    std::fs::create_dir(tree.path().join("0.10.1-dev.2")).unwrap();
    assert_eq!(reads("0.10.1-dev.2"), ["0.10.0", "0.10.1-dev.2"]);
    assert_eq!(reads("0.10.1"), ["0.10.0", "0.10.1"]);
}

/// The previous release's staging is destroyed from its own directory, with
/// the recording of the code's version beside it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_staging_of_the_previous_release_outlives_the_upgrade() {
    let tree = tempfile::tempdir().unwrap();
    for adapter in Adapter::ALL {
        make(tree.path(), "0.0.9", adapter, &own(adapter));
        make(tree.path(), VERSION, adapter, &Files::new());
    }
    let previous = &read_by(tree.path(), VERSION)[0];
    assert_eq!(previous, "0.0.9");
    let at = |adapter| dir(tree.path(), previous, adapter);
    read_whole(&at(Adapter::Local), Adapter::Local);
    read_whole(&at(Adapter::Gcp), Adapter::Gcp);
    local::outlives(&at(Adapter::Local)).await;
    gcp::outlives(&at(Adapter::Gcp)).await;
}

fn read_whole(dir: &Path, adapter: Adapter) {
    let records = tree::records(dir, adapter);
    assert!(!records.is_empty());
    super::read(&records).unwrap_or_else(|e| panic!("{e:#?}"));
}
