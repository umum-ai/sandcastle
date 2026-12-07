//! The Google Cloud adapter (PRD §8, GCP column), on the APIs' REST (JSON)
//! endpoints through `reqwest` (PRD §13). Built so far: the credentials, the
//! Store on Cloud Storage, the executions on Cloud Run, the builds on Cloud
//! Build, the images on Artifact Registry, the state locks and the remnants;
//! the `Registry` and `Jobs` are not ([`missing`]).

pub mod build;
pub mod credentials;
#[cfg(feature = "double")]
pub mod double;
pub mod executor;
pub mod images;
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
    /// Artifact Registry's API v1.
    pub artifacts: String,
}

impl Endpoints {
    /// Google's own.
    #[must_use]
    pub fn google() -> Self {
        Self {
            storage: storage::STORAGE.into(),
            run: "https://run.googleapis.com".into(),
            build: "https://cloudbuild.googleapis.com".into(),
            artifacts: "https://artifactregistry.googleapis.com".into(),
        }
    }

    /// All of them at `base`: one double serves them.
    #[must_use]
    pub fn all(base: &str) -> Self {
        Self {
            storage: base.into(),
            run: base.into(),
            build: base.into(),
            artifacts: base.into(),
        }
    }
}
