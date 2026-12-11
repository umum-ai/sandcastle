//! A release, and its rehearsal.
//!
//! What a tag, or any other ref, publishes, under which names, and how a second run completes
//! what the first left: [`publish`]. The workflow
//! `.github/workflows/release.yml` builds, and calls it through the binary (`xtask release`, [`tools`]).
//! GitHub's releases and the image registry are behind [`Releases`] and [`Registry`].

pub mod tools;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::archive;

/// The binaries of a release, by the names of their assets.
pub const BINARIES: [&str; 3] = [
    "sandcastle-aarch64-apple-darwin",
    "sandcastle-x86_64-unknown-linux-musl",
    "sandcastle-aarch64-unknown-linux-musl",
];

/// The image of each platform, as `docker save` writes one.
pub const IMAGES: [&str; 2] = ["image-amd64.tar", "image-arm64.tar"];

/// The checksums of the other assets, as `sha256sum -c` reads them.
pub const SUMS: &str = "SHA256SUMS";

/// What a run on a ref is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Run {
    /// On the tag of the code's version: it publishes.
    Release,
    /// On any branch: the same builds, nothing published.
    Rehearsal,
}

impl Run {
    /// The run on `git_ref` (`refs/tags/…`, `refs/heads/…`) of a code of `version`.
    ///
    /// # Errors
    ///
    /// When the ref is a tag and not the version's, `v<version>`.
    pub fn of(git_ref: &str, version: &str) -> Result<Self, String> {
        match git_ref.strip_prefix("refs/tags/") {
            None => Ok(Self::Rehearsal),
            Some(tag) if tag.strip_prefix('v') == Some(version) => Ok(Self::Release),
            Some(tag) => Err(format!(
                "the tag is {tag} and the code's version is {version}, whose tag is v{version}: nothing is published"
            )),
        }
    }
}

/// A release as GitHub holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Not published yet: its assets can change.
    pub draft: bool,
    /// The assets' digests (`sha256:<hex>`) by name; empty for an upload that did not end.
    pub assets: BTreeMap<String, String>,
}

/// GitHub's releases of the repository.
pub trait Releases {
    /// The release of `tag`, a draft too.
    ///
    /// # Errors
    ///
    /// When GitHub does not answer the read.
    fn find(&self, tag: &str) -> Result<Option<Release>, String>;

    /// Makes the draft release of `tag`, with no asset.
    ///
    /// # Errors
    ///
    /// When GitHub refuses it.
    fn draft(&self, tag: &str) -> Result<(), String>;

    /// Uploads `file` to the release of `tag`, in the place of an asset of its name.
    ///
    /// # Errors
    ///
    /// When the upload does not end.
    fn upload(&self, tag: &str, file: &Path) -> Result<(), String>;

    /// Publishes the draft of `tag`.
    ///
    /// # Errors
    ///
    /// When GitHub refuses it.
    fn publish(&self, tag: &str) -> Result<(), String>;
}

/// The image's repository in its registry.
pub trait Registry {
    /// Pushes the image `file` under no name, and gives its digest.
    ///
    /// # Errors
    ///
    /// When the push does not end.
    fn push(&self, file: &Path) -> Result<String, String>;

    /// Puts `name` on the index of the images `digests`; the same digests make the same index.
    ///
    /// # Errors
    ///
    /// When the registry refuses it.
    fn index(&self, name: &str, digests: &[String]) -> Result<(), String>;

    /// The digest `name` is on.
    ///
    /// # Errors
    ///
    /// When the registry does not answer the read.
    fn digest(&self, name: &str) -> Result<Option<String>, String>;
}

/// Publishes what `dist` holds ([`BINARIES`], the archive, [`IMAGES`]) as the release of `version`
/// where `git_ref` is its tag, and says what it did. A rehearsal checks `dist` and publishes nothing.
///
/// The release stays a draft until its assets and the image's names (`version` and `commit`) are
/// there, so a run that failed before that leaves a draft, which the next run completes: it uploads
/// what the draft lacks or holds with other bytes, and puts both names on its own images. A release
/// already published, also by a run that failed after it or lost GitHub's answer, is only checked.
///
/// # Errors
///
/// When the tag is another version's or `dist` lacks something (both before any call), a call fails,
/// or the release was published without all of it.
pub fn publish(
    git_ref: &str,
    version: &str,
    commit: &str,
    dist: &Path,
    releases: &impl Releases,
    registry: &impl Registry,
) -> Result<String, String> {
    let run = Run::of(git_ref, version)?;
    let assets = assets(dist)?;
    let images = IMAGES.map(|image| dist.join(image));
    if let Some(image) = images.iter().find(|image| !image.is_file()) {
        return Err(format!("{} is missing", image.display()));
    }
    if run == Run::Rehearsal {
        return Ok(format!(
            "rehearsed {version}: every asset and image is there, and nothing is published"
        ));
    }
    let tag = format!("v{version}");
    let held = match releases.find(&tag)? {
        Some(release) if !release.draft => {
            published_whole(&release, &assets, version, commit, registry)
                .map_err(|e| format!("{tag} is published already, and {e}"))?;
            return Ok(format!("{tag} is published already: nothing changed"));
        }
        Some(draft) => draft.assets,
        None => {
            releases.draft(&tag)?;
            BTreeMap::new()
        }
    };
    for (name, (file, digest)) in &assets {
        if held.get(name) != Some(digest) {
            releases.upload(&tag, file)?;
        }
    }
    let digests = images
        .iter()
        .map(|image| registry.push(image))
        .collect::<Result<Vec<_>, _>>()?;
    for name in [version, commit] {
        registry.index(name, &digests)?;
    }
    releases.publish(&tag)?;
    Ok(format!(
        "published {tag}, its image under {version} and {commit}"
    ))
}

/// The assets of a release by name, each with its file in `dist` and its digest as GitHub writes it:
/// the binaries, the archive, and their [`SUMS`], which is written here.
fn assets(dist: &Path) -> Result<BTreeMap<String, (PathBuf, String)>, String> {
    let mut assets = BTreeMap::new();
    let mut sums = String::new();
    for name in BINARIES.into_iter().chain([archive::NAME]) {
        let file = dist.join(name);
        let bytes = fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let sum = sha256(&bytes);
        let _ = writeln!(sums, "{sum}  {name}");
        assets.insert(name.to_owned(), (file, format!("sha256:{sum}")));
    }
    let file = dist.join(SUMS);
    fs::write(&file, &sums).map_err(|e| format!("{}: {e}", file.display()))?;
    let digest = format!("sha256:{}", sha256(sums.as_bytes()));
    assets.insert(SUMS.to_owned(), (file, digest));
    Ok(assets)
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Fails where the published `release` lacks one of `assets` (their bytes are not compared: a build
/// is not reproducible), or the image's two names are not on one image.
fn published_whole(
    release: &Release,
    assets: &BTreeMap<String, (PathBuf, String)>,
    version: &str,
    commit: &str,
    registry: &impl Registry,
) -> Result<(), String> {
    if let Some(name) = assets
        .keys()
        .find(|name| !release.assets.contains_key(*name))
    {
        return Err(format!("its asset {name} is missing"));
    }
    let image = registry.digest(version)?;
    if image.is_none() || image != registry.digest(commit)? {
        return Err(format!(
            "the image's names {version} and {commit} are not on one image"
        ));
    }
    Ok(())
}
