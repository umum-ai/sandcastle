//! The Google Cloud adapter (PRD §8, GCP column), on the APIs' REST (JSON)
//! endpoints through `reqwest` (PRD §13). Built so far: the credentials and
//! the Store on Cloud Storage; the other providers come with roadmap 47's
//! parts.

pub mod build;
pub mod credentials;
#[cfg(feature = "double")]
pub mod double;
pub mod executor;
pub mod missing;
pub mod process;
pub mod remnants;
pub mod state;
pub mod storage;

/// The base URLs of the Google APIs the adapter calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// Cloud Storage's JSON API.
    pub storage: String,
    /// Cloud Run's Admin API v2.
    pub run: String,
    /// Cloud Build's API v1.
    pub build: String,
}

impl Endpoints {
    /// Google's own.
    #[must_use]
    pub fn google() -> Self {
        Self {
            storage: storage::STORAGE.into(),
            run: "https://run.googleapis.com".into(),
            build: "https://cloudbuild.googleapis.com".into(),
        }
    }

    /// All three at `base`: one double serves them.
    #[must_use]
    pub fn all(base: &str) -> Self {
        Self {
            storage: base.into(),
            run: base.into(),
            build: base.into(),
        }
    }
}
