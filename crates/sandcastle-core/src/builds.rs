//! The build index, `builds/<incarnation>/<key>`.
//!
//! An image's or an asset bundle's key hashes its build inputs, never the
//! commit SHA, and a hit comes only from the same staging incarnation. An
//! entry is the claim of a miss until its build ends, then the artifact it
//! built, or the failure that leaves the key free for the next claim.

use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    config::Output,
    providers::BuildRequest,
    staging::BuildRef,
    store::{Store, StoreError},
};

pub const BUILDS: &str = "builds/";

/// A published `assets` build that ended with nothing at its tag.
///
/// A builder that publishes ([`crate::providers::Builder::publishes`])
/// answers it when the build ended successfully while its destination's
/// tag holds nothing: removed since, by a sweep of the same digest. The
/// build has ended and the absence is confirmed, so the
/// core builds it again under a fresh claim; it is never pushed.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Unpublished(pub String);

/// A build whose outcome could not be read.
///
/// The context of an error that a builder that publishes met reading its
/// destination's tag once its build ended successfully, or reading whether
/// a build it submitted ended at all (a create whose answer was lost, a
/// poll that failed): what the build made is unknown, not failed, and its
/// claim stays for a takeover, or a removal, to find by tag.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Unread(pub String);

/// The entry of the build key `key` in the incarnation `inc`.
#[must_use]
pub fn builds_key(inc: &str, key: &str) -> String {
    format!("{BUILDS}{inc}/{key}")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Entry {
    /// A miss, claimed by `execution`: it awaits the attempt `attempt`,
    /// submitted by the build `from` (by itself, or by the dead execution
    /// whose claim it took).
    Claimed {
        execution: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        /// A dispatch may have been accepted. Never infer absence from an empty list.
        #[serde(default)]
        dispatched: bool,
        /// Workflow run identifier, when the dispatch reply arrived.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_id: Option<u64>,
        attempt: String,
        from: BuildRef,
        /// An image's attempt is found by the builder, an asset bundle's in
        /// the registry.
        output: Output,
    },
    /// A hit: written only after a successful build (of an asset bundle:
    /// and its push).
    Built {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        owner: Option<String>,
        /// Publication location for images consumed through a registry.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        /// The image digest, local ID, or asset digest.
        digest: String,
        /// The build's full output, or the note that it was lost.
        link: String,
        from: BuildRef,
    },
    /// The attempt failed: the next execution that needs the key claims it.
    Failed { attempt: String, from: BuildRef },
    /// A claim of a destroyed incarnation being removed: written before
    /// what its attempt made is removed, so that every pass that takes it up
    /// removes the same thing. `gone`: the tag of its image (named by the
    /// pass that wins the entry's delete; none when an image record issued
    /// it, or it is gone), the digest of its asset bundle (removed, and
    /// named, through its sweep record), none when it made nothing.
    /// `image`: the ID of the image whose tag `gone` is, deleted after its
    /// untag ([`crate::providers::Images::delete`]).
    Removing {
        attempt: String,
        output: Output,
        gone: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        image: Option<String>,
    },
}

/// The entry at the Store key `k` ([`builds_key`]).
///
/// # Errors
///
/// When the Store fails or the record does not parse.
pub fn read(store: &dyn Store, k: &str) -> Result<Option<(u64, Entry)>, StoreError> {
    let Some(record) = store.get(k)? else {
        return Ok(None);
    };
    let entry =
        serde_json::from_slice(&record.value).map_err(|e| StoreError::Io(format!("{k}: {e}")))?;
    Ok(Some((record.generation, entry)))
}

/// Writes `entry` at the Store key `k` if the record is still at
/// `generation` (0: absent); the new generation, or `None` when another
/// write came first.
///
/// # Panics
///
/// When the entry does not serialize, which no build entry fails to do.
///
/// # Errors
///
/// When the Store fails, other than by a conflicting generation.
pub fn write(
    store: &dyn Store,
    k: &str,
    entry: &Entry,
    generation: u64,
) -> Result<Option<u64>, StoreError> {
    let value = serde_json::to_vec(entry).expect("a build entry serializes");
    match store.put(k, &value, generation) {
        Ok(generation) => Ok(Some(generation)),
        Err(StoreError::Conflict(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// A new attempt id: 32 lowercase hex digits.
///
/// # Errors
///
/// When the system has no random bytes to give.
pub fn attempt_id() -> Result<String, StoreError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| StoreError::Io(format!("random id: {e}")))?;
    Ok(crate::bundles::hex::encode(&bytes))
}

/// Fingerprint of a pinned checkout for a remote source reader.
///
/// # Errors
///
/// When a file cannot be read.
pub fn context_digest(context: &Path) -> std::io::Result<String> {
    Ok(crate::bundles::hex::encode(
        &context_hash(context)?.finalize(),
    ))
}

fn context_hash(context: &Path) -> std::io::Result<Sha256> {
    let mut hash = Sha256::new();
    let mut field = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    let mut files = Vec::new();
    tree(context, b"", &mut files)?;
    field(b"tree");
    for (path, kind, contents) in &files {
        field(path);
        field(kind.as_bytes());
        field(contents);
    }
    Ok(hash)
}

/// The key of a build.
///
/// It is a SHA-256 over the context's tree (each file's path, contents and
/// exec bit; a link's target), the Dockerfile, the target, the build
/// arguments, the output kind and the builder's version. The attempt is not an
/// input, nor are the build secrets: neither their ids, sources nor values.
///
/// # Errors
///
/// When the context tree or a file in it cannot be read.
pub fn key(request: &BuildRequest, version: &str) -> std::io::Result<String> {
    let mut hash = context_hash(&request.context)?;
    let mut field = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    };
    field(b"dockerfile");
    field(request.dockerfile.as_bytes());
    field(b"target");
    field(request.target.as_deref().unwrap_or_default().as_bytes());
    field(&[u8::from(request.target.is_some())]);
    field(b"args");
    for (name, value) in &request.args {
        field(name.as_bytes());
        field(value.as_bytes());
    }
    field(b"output");
    field(match request.output {
        Output::Image => b"image",
        Output::Assets => b"assets",
    });
    field(b"builder");
    field(version.as_bytes());
    Ok(crate::bundles::hex::encode(&hash.finalize()))
}

/// Every file and link under `dir`, sorted by path: its path with `/`, its
/// kind (`file`, `exec` for a file with an exec bit, `link`) and its
/// contents (a link's target). Paths and targets are kept as their exact
/// bytes (on Unix, the bytes Git stored): a lossy conversion would let two
/// trees with different names share a key.
fn tree(
    dir: &Path,
    prefix: &[u8],
    out: &mut Vec<(Vec<u8>, &'static str, Vec<u8>)>,
) -> std::io::Result<()> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = [prefix, entry.file_name().as_encoded_bytes()].concat();
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.is_dir() {
            tree(&entry.path(), &[&path[..], b"/"].concat(), out)?;
        } else if meta.file_type().is_symlink() {
            let target = std::fs::read_link(entry.path())?;
            out.push((path, "link", target.as_os_str().as_encoded_bytes().to_vec()));
        } else {
            let kind = if executable(&meta) { "exec" } else { "file" };
            out.push((path, kind, std::fs::read(entry.path())?));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::PathBuf};

    use super::*;

    fn context_with(name: &[u8]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sandcastle-key-{}", attempt_id().unwrap()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(OsStr::from_bytes(name)), b"same").unwrap();
        dir
    }

    fn key_of(context: PathBuf) -> String {
        let key = key(&request_of(context.clone()), "v1").unwrap();
        std::fs::remove_dir_all(context).unwrap();
        key
    }

    fn request_of(context: PathBuf) -> BuildRequest {
        BuildRequest {
            source: None,
            context,
            dockerfile: "Dockerfile".into(),
            target: None,
            args: std::collections::BTreeMap::default(),
            output: Output::Image,
            attempt: "a".into(),
            inc: String::new(),
            destination: None,
            secrets: std::collections::BTreeMap::default(),
        }
    }

    /// The same inputs give the same key whether build secrets are bound
    /// or not, and whatever their ids and sources.
    #[test]
    fn build_secrets_are_no_part_of_the_key() {
        let context = context_with(b"Dockerfile");
        let absent = request_of(context.clone());
        let bound = |pairs: &[(&str, &str)]| BuildRequest {
            secrets: (pairs.iter())
                .map(|(id, source)| ((*id).to_owned(), (*source).to_owned()))
                .collect(),
            ..absent.clone()
        };
        let added = bound(&[("pkg_token", "builder-access-token")]);
        let renamed = bound(&[("npm_token", "pkg-token-2")]);
        let keys: Vec<_> = [absent.clone(), added, renamed]
            .iter()
            .map(|r| key(r, "v1").unwrap())
            .collect();
        std::fs::remove_dir_all(context).unwrap();
        assert_eq!(keys[0], keys[1]);
        assert_eq!(keys[0], keys[2]);
    }

    #[test]
    fn paths_that_differ_only_in_bytes_outside_utf8_give_distinct_keys() {
        // `\u{fffd}` is what a lossy conversion makes of the byte 0xff.
        let replacement = key_of(context_with("a\u{fffd}".as_bytes()));
        let raw = key_of(context_with(b"a\xff"));
        assert_ne!(replacement, raw);
    }
}
