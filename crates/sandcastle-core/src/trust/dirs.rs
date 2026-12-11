//! What an approval records of each directory it approves, and how a
//! pending approval is shown against those records (`engineering/staging.md`).
//!
//! Every directory of every component an approval approves (its own
//! `directories` and its remote modules', the whole closure) gets a record
//! `trust/dirs/<key>`: the commit approved and the digest of the
//! directory's own files, each file counted for its nearest reached
//! directory (a nested module's files are not its caller's). The latest
//! approval of a directory replaces its record. A pending component lists a
//! directory only when its digest differs from its record's, linked to
//! GitHub's compare view from the approved commit; one never approved is
//! linked against its repository's default branch.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    bundles::{File, hex},
    config::GitHub,
    staging::{Component, Directory, RemoteModule, Untrusted},
    store::{Store, StoreError},
};

use super::TRUST;

/// The prefix of the directories' records, in the app-only area.
pub const DIRS: &str = "trust/dirs/";

/// A directory of a pending component, as its approval records it.
///
/// Its repository, its path there, the commit it is at, the digest of its
/// own files and its repository's default branch (the base of its link
/// when it was never approved).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dir {
    pub repo: String,
    pub path: String,
    pub commit: String,
    pub digest: String,
    pub default: String,
}

/// The record of a directory's latest approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approved {
    pub repo: String,
    pub path: String,
    pub commit: String,
    pub digest: String,
    pub approval: String,
    pub by: String,
    pub at: String,
}

/// The key of the record of the directory `path` of `repo`: hashed, so
/// that a directory and one nested in it are two keys of the same depth.
#[must_use]
pub fn dir_key(repo: &str, path: &str) -> String {
    let named = Sha256::digest(format!("{repo}\n{}", path.trim_matches('/')));
    debug_assert!(DIRS.starts_with(TRUST));
    format!("{DIRS}{}", hex::encode(&named))
}

/// Each of `directories` (of `repo` at `commit`) with the digest of its own
/// files among `files`: a file counts for the longest directory its path is
/// under.
///
/// # Panics
///
/// When a list of paths and hex does not serialize, which none fails to do.
#[must_use]
pub fn of(
    repo: &str,
    commit: &str,
    default: &str,
    directories: &[String],
    files: &[File],
) -> Vec<Dir> {
    let under = |dir: &str, path: &str| {
        let dir = dir.trim_matches('/');
        dir.is_empty() || dir == "." || path.starts_with(&format!("{dir}/"))
    };
    directories
        .iter()
        .map(|dir| {
            let own: Vec<_> = files
                .iter()
                .filter(|f| {
                    let nearest = directories
                        .iter()
                        .filter(|d| under(d, &f.path))
                        .max_by_key(|d| d.trim_matches('/').len());
                    nearest == Some(dir)
                })
                .map(|f| (f.path.as_str(), hex::encode(&f.bytes)))
                .collect();
            let digest = serde_json::to_vec(&own).expect("paths and hex serialize");
            Dir {
                repo: repo.to_owned(),
                path: dir.trim_matches('/').to_owned(),
                commit: commit.to_owned(),
                digest: hex::encode(&Sha256::digest(digest)),
                default: default.to_owned(),
            }
        })
        .collect()
}

/// The latest approval of the directory `path` of `repo`, if any.
///
/// # Errors
///
/// When the Store fails.
pub fn last(store: &dyn Store, repo: &str, path: &str) -> Result<Option<Approved>, StoreError> {
    let Some(record) = store.get(&dir_key(repo, path))? else {
        return Ok(None);
    };
    Ok(serde_json::from_slice(&record.value).ok())
}

/// Records `dir` as approved by `approval`, replacing its earlier record.
///
/// # Errors
///
/// When the Store fails.
///
/// # Panics
///
/// When the record does not serialize, which none fails to do.
pub fn record(
    store: &dyn Store,
    dir: &Dir,
    approval: &str,
    by: &str,
    at: &str,
) -> Result<(), StoreError> {
    let key = dir_key(&dir.repo, &dir.path);
    let record = Approved {
        repo: dir.repo.clone(),
        path: dir.path.clone(),
        commit: dir.commit.clone(),
        digest: dir.digest.clone(),
        approval: approval.into(),
        by: by.into(),
        at: at.into(),
    };
    let value = serde_json::to_vec(&record).expect("a directory's record serializes");
    loop {
        let generation = store.get(&key)?.map_or(0, |r| r.generation);
        match store.put(&key, &value, generation) {
            Ok(_) => return Ok(()),
            // another approval wrote it meanwhile: this one is the latest
            Err(StoreError::Conflict(_)) => {}
            Err(e) => return Err(e),
        }
    }
}

/// The directory `dir` as a pending approval lists it: `None` when its
/// content is what was last approved of it; else linked from the commit
/// approved, or from its repository's default branch when never approved.
fn listed(store: &dyn Store, github: &GitHub, dir: &Dir) -> Result<Option<Directory>, StoreError> {
    let base = match last(store, &dir.repo, &dir.path)? {
        Some(approved) if approved.digest == dir.digest => return Ok(None),
        Some(approved) => approved.commit,
        None => dir.default.clone(),
    };
    Ok(Some(Directory::at(
        github,
        &dir.repo,
        &dir.commit,
        &base,
        &dir.path,
    )))
}

/// The component `untrusted` as its pending approval shows it against the
/// latest records: only its directories (its own and its remote modules')
/// whose content differs from what was last approved of them.
///
/// # Errors
///
/// When the Store fails.
pub fn shown(
    store: &dyn Store,
    github: &GitHub,
    untrusted: &Untrusted,
) -> Result<Component, StoreError> {
    let mut directories = Vec::new();
    for dir in &untrusted.directories {
        directories.extend(listed(store, github, dir)?);
    }
    directories.sort_by(|a, b| a.path.cmp(&b.path));
    let mut remote_modules = Vec::new();
    for dir in &untrusted.remote_modules {
        if let Some(Directory { path, diff_url }) = listed(store, github, dir)? {
            remote_modules.push(RemoteModule {
                repo: dir.repo.clone(),
                commit: dir.commit.clone(),
                path,
                diff_url,
            });
        }
    }
    Ok(Component {
        repo: untrusted.repo.clone(),
        path: untrusted.path.clone(),
        directories,
        remote_modules,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, contents: &str) -> File {
        File {
            path: path.into(),
            exec: false,
            bytes: contents.as_bytes().to_vec(),
        }
    }

    /// A nested module's files count for it alone: a change in it changes
    /// its digest and not its caller's.
    #[test]
    fn a_file_counts_for_its_nearest_reached_directory() {
        let dirs = ["stack".to_owned(), "stack/modules/run".to_owned()];
        let digests = |run: &str| -> Vec<String> {
            let files = [
                file("stack/main.tf", "module"),
                file("stack/modules/run/main.tf", run),
            ];
            of("o/r", "c", "main", &dirs, &files)
                .into_iter()
                .map(|d| d.digest)
                .collect()
        };
        let (before, after) = (digests("one"), digests("two"));
        assert_eq!(before[0], after[0], "the stack's own files are the same");
        assert_ne!(before[1], after[1]);
    }
}
