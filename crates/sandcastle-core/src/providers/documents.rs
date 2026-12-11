//! The fetch of a client's metadata document (PRD §11.2).

use async_trait::async_trait;

use super::Result;

/// The most a client's metadata document may hold, in bytes.
pub const DOCUMENT_LIMIT: usize = 64 * 1024;

/// Fetches a client's metadata document (PRD §11.2: a client whose id is
/// the URL of its document).
#[async_trait]
pub trait Documents: Send + Sync {
    /// The body of a `200` answer to a GET of `url`, at most
    /// [`DOCUMENT_LIMIT`] bytes. Any other status (a redirect included, never
    /// followed), a failed connection or a body past the limit is an error;
    /// a body past the limit is not read further. The core bounds the whole
    /// fetch on its clock.
    async fn fetch(&self, url: &str) -> Result<Vec<u8>>;
}

/// The fetcher of an instance that fetches no documents: every fetch fails.
pub struct NoDocuments;

#[async_trait]
impl Documents for NoDocuments {
    async fn fetch(&self, _url: &str) -> Result<Vec<u8>> {
        anyhow::bail!("this instance fetches no client metadata documents")
    }
}
