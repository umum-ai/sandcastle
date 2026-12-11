//! The Google Cloud adapter (PRD §8, GCP column), on the APIs' REST (JSON)
//! endpoints through `reqwest` (PRD §13). Built so far: the credentials, the
//! Store on Cloud Storage, the executions on Cloud Run, the builds on Cloud
//! Build, the images and the asset bundles on Artifact Registry, the state
//! locks, the remnants, the migration jobs on Cloud Run with their
//! output on Cloud Logging, and the env secrets on Secret Manager.

pub mod assets;
pub mod build;
pub mod credentials;
#[cfg(feature = "double")]
pub mod double;
pub mod executor;
pub mod images;
pub mod jobs;
pub mod process;
pub mod read_state;
pub mod records;
pub mod remnants;
pub mod root_locks;
pub mod secrets;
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
    /// Cloud Logging's API v2.
    pub logging: String,
    /// Secret Manager's API v1.
    pub secrets: String,
    /// IAM Service Account Credentials' API v1.
    pub iam: String,
    /// The OCI distribution API of a repository's host, `<host>` standing
    /// for the host (`<region>-docker.pkg.dev`).
    pub docker: String,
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
            logging: "https://logging.googleapis.com".into(),
            secrets: "https://secretmanager.googleapis.com".into(),
            iam: "https://iamcredentials.googleapis.com".into(),
            docker: "https://<host>".into(),
        }
    }

    /// All of them at `base`: one double serves them, a repository host's
    /// OCI API under `/<host>`.
    #[must_use]
    pub fn all(base: &str) -> Self {
        Self {
            storage: base.into(),
            run: base.into(),
            build: base.into(),
            artifacts: base.into(),
            logging: base.into(),
            secrets: base.into(),
            iam: base.into(),
            docker: format!("{base}/<host>"),
        }
    }
}
