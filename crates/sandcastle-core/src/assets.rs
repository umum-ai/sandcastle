//! An asset bundle as an OCI artifact (PRD §9.3).
//!
//! The layout every adapter shares: a manifest of the artifact type [`ARTIFACT_TYPE`], the empty
//! config and one gzipped tar layer of the stage's files. What is shared is
//! the making and reading of that layout and the unpacking of its files, not
//! a registry client: each adapter speaks to its registry its own way.
//!
//! The files are the service's, built from its code, which is not trusted
//! (PRD §11.1): unpacking refuses an artifact holding a link that resolves
//! outside its extraction directory, before anything is written or read.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Component, Path},
};

use anyhow::{Context, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::providers::Registry;

/// The `artifactType` of an asset bundle's manifest.
pub const ARTIFACT_TYPE: &str = "application/vnd.sandcastle.assets.v1";
/// The empty config of an OCI 1.1 artifact, and its content.
pub const EMPTY_CONFIG: &str = "application/vnd.oci.empty.v1+json";
pub const EMPTY: &[u8] = b"{}";
/// The media type of the one layer, the files as a gzipped tar.
pub const LAYER: &str = "application/vnd.oci.image.layer.v1.tar+gzip";
/// The media type of the manifest.
pub const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";

/// How many links a link's target may go through before it counts as a loop.
const MAX_LINKS: usize = 40;

/// `sha256:<hex>` of `bytes`.
#[must_use]
pub fn sha256(bytes: &[u8]) -> String {
    let hex = Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        });
    format!("sha256:{hex}")
}

/// An asset bundle ready to push: its manifest and the digests of its blobs.
pub struct Artifact {
    /// The manifest's bytes, and their digest: the artifact's.
    pub manifest: Vec<u8>,
    pub digest: String,
    /// The layer, the gzipped tar of the files.
    pub layer: Vec<u8>,
    pub layer_digest: String,
    /// The digest of the empty config ([`EMPTY`]).
    pub config_digest: String,
}

/// The artifact of the gzipped tar `layer`.
///
/// # Panics
///
/// Never: its manifest is a JSON value, which always serializes.
#[must_use]
pub fn artifact(layer: Vec<u8>) -> Artifact {
    let (layer_digest, config_digest) = (sha256(&layer), sha256(EMPTY));
    let manifest = json!({
        "schemaVersion": 2,
        "mediaType": MANIFEST,
        "artifactType": ARTIFACT_TYPE,
        "config": {"mediaType": EMPTY_CONFIG, "digest": config_digest, "size": EMPTY.len()},
        "layers": [{"mediaType": LAYER, "digest": layer_digest, "size": layer.len()}],
    });
    let manifest = serde_json::to_vec(&manifest).expect("a JSON value");
    Artifact {
        digest: sha256(&manifest),
        manifest,
        layer,
        layer_digest,
        config_digest,
    }
}

/// The files under `dir` as a gzipped tar, links kept as links, with
/// neither times nor owners, in the order of their names: the same files
/// give the same digest, whatever order the directory lists them in.
///
/// # Errors
///
/// When `dir` cannot be read.
pub fn pack(dir: &Path) -> std::io::Result<Vec<u8>> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    tar.follow_symlinks(false);
    append_sorted(&mut tar, dir, dir)?;
    tar.into_inner()?.finish()
}

fn append_sorted<W: std::io::Write>(
    tar: &mut tar::Builder<W>,
    root: &Path,
    dir: &Path,
) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = entry.path();
        let name = path.strip_prefix(root).expect("under the root");
        tar.append_path_with_name(&path, name)?;
        if entry.file_type()?.is_dir() {
            append_sorted(tar, root, &path)?;
        }
    }
    Ok(())
}

/// The digest of the one layer of the asset bundle whose manifest is
/// `manifest`.
///
/// # Errors
///
/// When it is not an asset bundle's manifest: another artifact type, or not
/// exactly one gzipped tar layer.
pub fn layer_of(manifest: &[u8]) -> anyhow::Result<String> {
    let manifest: Value = serde_json::from_slice(manifest).context("its manifest is not JSON")?;
    let kind = manifest["artifactType"].as_str();
    ensure!(
        kind == Some(ARTIFACT_TYPE),
        "not an asset bundle: artifact type {kind:?}"
    );
    let layers = manifest["layers"].as_array().map_or(&[][..], Vec::as_slice);
    let [layer] = layers else {
        bail!("not an asset bundle: {} layers, not one", layers.len());
    };
    ensure!(
        layer["mediaType"] == LAYER,
        "not an asset bundle: its layer is {}",
        layer["mediaType"]
    );
    layer["digest"]
        .as_str()
        .map(str::to_owned)
        .context("not an asset bundle: its layer has no digest")
}

/// Writes the files of the gzipped tar `layer` into `dest`.
///
/// Every link it holds is resolved first, through the links before it, and an archive
/// with one that leads outside `dest` (an absolute target, or one climbing
/// out through `..`) writes nothing. A hard link to a symbolic link is
/// that symbolic link read from the hard link's directory, as Linux's `link`
/// makes it there (GNU tar writes one for a symbolic link with two names):
/// so it is checked, and followed on the way of every other link.
///
/// # Errors
///
/// When the layer is not a gzipped tar, holds such a link, or cannot be
/// written.
pub fn unpack(layer: &[u8], dest: &Path) -> anyhow::Result<()> {
    let entries = || tar::Archive::new(flate2::read::GzDecoder::new(layer));
    let mut links = BTreeMap::new();
    let mut archive = entries();
    for entry in archive.entries()? {
        let entry = entry?;
        let kind = entry.header().entry_type();
        if !(kind.is_symlink() || kind.is_hard_link()) {
            continue;
        }
        let path = normal(&entry.path()?).context("an entry outside its directory")?;
        let target = entry.link_name()?.unwrap_or_default().into_owned();
        links.insert(path, (kind.is_symlink(), target));
    }
    for (path, (symlink, target)) in &links {
        // a symbolic link is relative to its directory, a hard link to the root
        let dir = path[..path.len() - 1].to_vec();
        let from = if *symlink { dir.clone() } else { Vec::new() };
        // a hard link to a symbolic link is that symbolic link again (Linux's
        // `link` follows no last link), read from the hard link's directory
        let again = if *symlink {
            Ok(None)
        } else {
            linked(&links, target, 0)
        };
        let escapes = |t: &Path| resolve(&links, dir.clone(), t, 0).is_none();
        if resolve(&links, from, target, 0).is_none()
            || again.map_or(true, |s| s.is_some_and(escapes))
        {
            bail!(
                "it holds {}, a link to {} outside its directory",
                path.join("/"),
                target.display()
            );
        }
    }
    entries().unpack(dest)?;
    Ok(())
}

/// The components of an entry's path; `None` for one that is absolute or
/// climbs.
fn normal(path: &Path) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(n) => parts.push(n.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts)
}

/// The target of the symbolic link that a hard link to `target` is again
/// (through hard links to hard links): `None` when it links no symbolic
/// link.
fn linked<'a>(
    links: &'a BTreeMap<Vec<String>, (bool, std::path::PathBuf)>,
    target: &Path,
    depth: usize,
) -> Result<Option<&'a Path>, Outside> {
    let mut parts: Vec<_> = target.components().collect();
    let Some(Component::Normal(last)) = parts.pop() else {
        return Err(Outside);
    };
    // the directories on its way are followed, its last component is not
    let mut at = resolve(
        links,
        Vec::new(),
        &parts.iter().collect::<std::path::PathBuf>(),
        depth,
    )
    .ok_or(Outside)?;
    at.push(last.to_string_lossy().into_owned());
    match links.get(&at) {
        None => Ok(None),
        Some((true, next)) => Ok(Some(next)),
        Some((false, next)) => linked(links, next, depth + 1),
    }
}

/// A way that leaves the root or passes more than [`MAX_LINKS`] links.
struct Outside;

/// Where `target`, read from the directory `at`, leads, every symbolic link
/// on its way followed (a hard link to one too, read from its own
/// directory); `None` when it leaves the root, is absolute or goes through
/// more than [`MAX_LINKS`] links.
fn resolve(
    links: &BTreeMap<Vec<String>, (bool, std::path::PathBuf)>,
    mut at: Vec<String>,
    target: &Path,
    depth: usize,
) -> Option<Vec<String>> {
    if depth > MAX_LINKS {
        return None;
    }
    for c in target.components() {
        match c {
            Component::Normal(n) => {
                at.push(n.to_string_lossy().into_owned());
                let next = match links.get(&at) {
                    Some((true, next)) => Some(next.as_path()),
                    Some((false, target)) => linked(links, target, depth + 1).ok()?,
                    None => None,
                };
                if let Some(next) = next {
                    at.pop();
                    at = resolve(links, at, next, depth + 1)?;
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                at.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(at)
}

/// Pulls the asset bundle `digest` of `inc` from `registry` and writes its
/// files into the empty directory `dest`.
///
/// # Errors
///
/// When the registry fails (its error names the digest), or the files
/// cannot be unpacked: an error naming the artifact's full reference.
pub async fn pull_into(
    registry: &dyn Registry,
    inc: &str,
    digest: &str,
    dest: &Path,
) -> anyhow::Result<()> {
    let layer = registry.pull(inc, digest).await?;
    unpack(&layer, dest).with_context(|| format!("unpacking {}", registry.reference(inc, digest)))
}

#[cfg(test)]
mod tests;
