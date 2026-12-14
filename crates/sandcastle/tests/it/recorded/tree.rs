//! The recordings on disk: `recorded/<version>/<adapter>/`, the files an
//! adapter stored, as it stored them.
//!
//! - `local`: the data directory's `store/` (each record's file whole, its
//!   generation on the first line, and the tombstones) and `state/`, and
//!   `registry/`, the layer of each asset bundle.
//! - `gcp`: each object of the Store's and of the state bucket, `store/…`
//!   and `state/…`, `generations.json`, the generation of each, and
//!   `registry/`, the manifests and the blobs of the asset bundles.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use sandcastle_core::{
    kinds::{KINDS, Kind},
    store::Store,
};
use sandcastle_gcp::double::Google;
use sandcastle_local::store::FsStore;

use crate::stand::ROOT;

/// The version of the code under test.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Files by their paths under a directory.
pub type Files = BTreeMap<String, Vec<u8>>;

/// Where the generations of the recorded objects are.
const GENERATIONS: &str = "generations.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adapter {
    Local,
    Gcp,
}

impl Adapter {
    pub const ALL: [Self; 2] = [Self::Local, Self::Gcp];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Gcp => "gcp",
        }
    }

    /// The kinds this adapter's instances write.
    pub fn kinds(self) -> impl Iterator<Item = &'static Kind> {
        KINDS.iter().filter(move |k| self == Self::Gcp || !k.gcp)
    }
}

/// The repository's recordings.
pub fn tree() -> PathBuf {
    Path::new(ROOT).join("recorded")
}

/// The directory of `version`'s recording on `adapter` in `tree`.
pub fn dir(tree: &Path, version: &str, adapter: Adapter) -> PathBuf {
    tree.join(version).join(adapter.name())
}

/// Makes `version`'s recording on `adapter` in `tree` again: `files`, and no
/// file of an earlier one.
pub fn make(tree: &Path, version: &str, adapter: Adapter, files: &Files) {
    let dir = dir(tree, version, adapter);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    write(&dir, files);
}

pub fn write(dir: &Path, files: &Files) {
    for (path, bytes) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}

/// Every file under `dir`; none when it is absent.
pub fn files(dir: &Path) -> Files {
    let mut found = Files::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        for entry in fs::read_dir(&next).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let name = path.strip_prefix(dir).unwrap().to_str().unwrap();
                found.insert(name.to_owned(), fs::read(&path).unwrap());
            }
        }
    }
    found
}

/// What the local adapter stored under its data directory `data`.
pub fn stored_locally(data: &Path) -> Files {
    let mut found = files(data);
    // the Store's lock file is held, never read
    found.retain(|path, _| {
        ["store/", "state/"].iter().any(|d| path.starts_with(d)) && path != "store/.lock"
    });
    found
}

/// `digest` as a file's name, and back.
pub fn file_of(digest: &str) -> String {
    digest.replace(':', "_")
}

pub fn digest_of(file: &str) -> String {
    file.replace('_', ":")
}

/// What the Google Cloud adapter stored in `buckets` of `google`.
pub fn stored_on(google: &Google, buckets: [&str; 2]) -> Files {
    let (mut found, mut generations) = (Files::new(), BTreeMap::new());
    for bucket in buckets {
        for name in google.names(bucket) {
            let (generation, bytes) = google.object(bucket, &name).unwrap();
            let path = format!("{bucket}/{name}");
            generations.insert(path.clone(), generation);
            found.insert(path, bytes);
        }
    }
    let mut index = serde_json::to_vec_pretty(&generations).unwrap();
    index.push(b'\n');
    found.insert(GENERATIONS.into(), index);
    let [manifests, blobs] = google.artifacts.published();
    for (version, manifest) in manifests {
        let (image, digest) = version.split_once('@').unwrap();
        let file = format!("registry/manifests/{image}/{}", file_of(digest));
        found.insert(file, manifest);
    }
    for (digest, blob) in blobs {
        found.insert(format!("registry/blobs/{}", file_of(&digest)), blob);
    }
    found
}

/// Puts the recorded objects and asset bundles of `dir` back on `google`.
pub fn restore(google: &Google, dir: &Path) {
    let index = fs::read(dir.join(GENERATIONS)).unwrap();
    let generations: BTreeMap<String, u64> = serde_json::from_slice(&index).unwrap();
    for (path, generation) in generations {
        let bytes = fs::read(dir.join(&path)).unwrap();
        let (bucket, name) = path.split_once('/').unwrap();
        google.restore(bucket, name, generation, &bytes);
    }
    let blobs = files(&dir.join("registry/blobs")).into_iter();
    let blobs: Vec<_> = blobs.map(|(f, blob)| (digest_of(&f), blob)).collect();
    for (file, manifest) in files(&dir.join("registry/manifests")) {
        let (image, digest) = file.rsplit_once('/').unwrap();
        let published =
            (google.artifacts).publish(&format!("{image}:recorded"), manifest, blobs.clone());
        assert_eq!(published, digest_of(digest));
    }
}

/// The records of the recording in `dir`, as `adapter`'s own Store reads
/// its files: each key and value.
pub fn records(dir: &Path, adapter: Adapter) -> Files {
    let store = dir.join("store");
    if adapter == Adapter::Gcp || !store.exists() {
        return files(&store);
    }
    let store = FsStore::open(&store).unwrap();
    let keys = store.list("").unwrap().into_iter();
    keys.map(|key| {
        let value = store.get(&key).unwrap().unwrap().value;
        (key, value)
    })
    .collect()
}

/// The versions whose recordings in `tree` the code of `version` reads: its
/// own and the previous release's, the highest below it, when there is one.
/// A prerelease (`0.1.2-dev.2`) is no release: it is never the previous one,
/// and it reads the release before its own (`0.1.1`).
pub fn read_by(tree: &Path, version: &str) -> Vec<String> {
    let release = |v: &str| {
        v.split_once('-')
            .map_or(v, |(release, _)| release)
            .to_owned()
    };
    let number = |v: &str| -> Vec<u64> { v.split('.').map(|n| n.parse().unwrap()).collect() };
    let entries = fs::read_dir(tree).into_iter().flatten();
    let versions = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
    let released = versions.filter(|v| !v.contains('-'));
    let before = released.filter(|v| number(v) < number(&release(version)));
    let previous = before.max_by_key(|v| number(v));
    previous.into_iter().chain([version.to_owned()]).collect()
}
