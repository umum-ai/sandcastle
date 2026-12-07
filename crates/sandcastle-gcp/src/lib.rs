//! The Google Cloud adapter (PRD §8, GCP column), on the APIs' REST (JSON)
//! endpoints through `reqwest` (PRD §13). Built so far: the credentials and
//! the Store on Cloud Storage; the other providers come with roadmap 46's
//! next epics.

pub mod credentials;
#[cfg(feature = "double")]
pub mod double;
pub mod missing;
pub mod storage;
