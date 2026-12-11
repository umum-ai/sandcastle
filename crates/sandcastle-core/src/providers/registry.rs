//! The instance's OCI registry (PRD §8 `Registry`) and what its pushes and
//! collections report.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use async_trait::async_trait;

use super::Result;

/// The instance's OCI registry (PRD §8 `Registry`), which holds the asset
/// bundles.
///
/// Each is an artifact addressed by its manifest's digest, in the repository
/// of its staging incarnation (`inc`, `staging::incarnation`), under the
/// instance's. Nothing reaches another incarnation's repository.
#[async_trait]
pub trait Registry: Send + Sync {
    /// Pushes the files under `dir` as one artifact tagged `tag` (the
    /// attempt that built it) into the repository of `inc`; returns its
    /// digest, `sha256:<hex>`. Before its first upload it gives `record` the
    /// digest of every blob it will upload and, apart, that of the manifest
    /// it will put, and uploads nothing when that fails. A failure names the
    /// digest and the registry.
    async fn push(&self, inc: &str, dir: &Path, tag: &str, record: &Recorder<'_>)
    -> Result<String>;
    /// The digest of the artifact tagged `tag` in the repository of `inc`;
    /// `None` when none is. Its fault is a [`Passing`] one as `contains`'s.
    async fn find(&self, inc: &str, tag: &str) -> Result<Option<String>>;
    /// The layer of the artifact `digest` of `inc`, the gzipped tar of its
    /// files, once its manifest is read as an asset bundle's
    /// ([`crate::assets::layer_of`]); [`crate::assets::pull_into`] unpacks
    /// it. A failure names the digest and the registry; its fault is a
    /// [`Passing`] one as `contains`'s, a body cut short among them.
    async fn pull(&self, inc: &str, digest: &str) -> Result<Vec<u8>>;
    /// Deletes the manifest `digest` from the repository of `inc` (and no
    /// other), by digest: the registry drops it with every tag naming it and
    /// keeps its blobs. One already absent counts as deleted. A refusal, or
    /// no answer, is an error naming the digest and the registry (the core
    /// bounds the wait for an answer on its clock, `sweep::REGISTRY_ANSWER`,
    /// here, in `delete_blob` and in `contains`).
    async fn delete(&self, inc: &str, digest: &str) -> Result<()>;
    /// Deletes the tag `tag` from the repository of `inc`, by name, with
    /// whatever of it is written (a tag whose current link a stop cut still
    /// has its index link, which a delete by digest does not find and which
    /// keeps the manifest it names linked); its manifest stays. One absent
    /// counts as deleted. A refusal, or no answer, is an error as `delete`'s.
    async fn delete_tag(&self, inc: &str, tag: &str) -> Result<()>;
    /// Deletes the blob `digest` from the repository of `inc` (and no
    /// other: another repository's blob of the same digest stays). One the
    /// repository does not know counts as deleted.
    async fn delete_blob(&self, inc: &str, digest: &str) -> Result<()>;
    /// Whether the repository of `inc` holds the artifact `digest`, asked
    /// once. `false` only when the registry answers the request for the
    /// digest that it is not there; any other failure is an error naming the
    /// digest and the registry, a [`Passing`] in its chain when the fault may
    /// be over the next time: a request of the registry or of its token
    /// service that ended without a whole answer, or that was answered with
    /// a status [`refused`] calls so.
    async fn contains(&self, inc: &str, digest: &str) -> Result<bool>;
    /// The artifact's full reference, `<registry>/<repository>@<digest>`.
    fn reference(&self, inc: &str, digest: &str) -> String;
    /// The full reference of the tag `tag` in the repository of `inc`,
    /// `<registry>/<repository>:<tag>`: where a builder that publishes an
    /// asset bundle itself puts it ([`BuildRequest::destination`]).
    fn destination(&self, inc: &str, tag: &str) -> String;
    /// Which of `digests` (blobs or manifests, `sha256:<hex>`) are
    /// *eligible*: their data is stored and no repository links them (no
    /// `link` file names them in any repository's `_layers` or
    /// `_manifests`), each with the bytes of its data; told without
    /// interrupting the registry. A digest whose links could not be read is
    /// unresolved, never eligible nor linked. On Artifact Registry deleting
    /// a version frees its bytes: nothing is ever eligible there.
    async fn eligible(&self, digests: &[String]) -> Result<Scan>;
    /// Frees the stored data of those of `digests` still eligible, checked
    /// again where no write can land meanwhile (on the local adapter: the
    /// registry stopped, the instance's registry gate held, then started and
    /// answering again before it returns), and reports what it freed. It
    /// deletes no manifest, tag or link, and frees nothing a link names.
    /// What the collection deleted it gives `record` before the registry
    /// accepts a write again (a later push may link a freed digest anew, so
    /// no later scan can tell it was freed), and starts nothing when that
    /// fails. Called again after a failure or by a taker, it finishes what an
    /// earlier call left (a collector still running ends first). On
    /// Artifact Registry it frees nothing.
    async fn free(&self, digests: &[String], record: &Collected<'_>) -> Result<Scan>;
}

/// A fault of one request of an outside service that may be over the next
/// time.
///
/// The request ended without a whole answer, was answered 408, 429 or any
/// 5xx, or gave nothing for too long. A staging's run asks a read that
/// met it again for a while ([`crate::again`]), and for no other error.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Passing(pub String);

/// The error of a request an outside service answered with
/// the status `status`, `said` telling that answer: [`Passing`] for 408, 429
/// and every 5xx.
#[must_use]
pub fn refused(status: u16, said: String) -> anyhow::Error {
    match status {
        408 | 429 | 500..=599 => Passing(said).into(),
        _ => anyhow::Error::msg(said),
    }
}

/// What a push gives before its first upload: the blob digests it will
/// upload, and the digest of the manifest it will put.
pub type Recorder<'a> = dyn for<'b> Fn(&'b [String], &'b str) -> Result<()> + Send + Sync + 'a;

/// What [`Registry::free`] gives before the registry accepts writes again.
///
/// It is the scan of its collection (its `unlinked`, the data it deleted; a
/// digest in none of its lists is absent, deleted by an earlier collection).
pub type Collected<'a> = dyn Fn(&Scan) -> Result<()> + Send + Sync + 'a;

/// What the registry's storage holds of some digests, as
/// [`Registry::eligible`] or [`Registry::free`] tells it. A digest in none
/// of the three has no data stored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scan {
    /// No repository links it: its bytes, stored (eligible) or freed.
    pub unlinked: BTreeMap<String, u64>,
    /// A repository links it: its data stays.
    pub linked: BTreeSet<String>,
    /// Its links could not be read, with why: it is neither.
    pub unresolved: BTreeMap<String, String>,
}
