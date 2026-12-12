//! Operator settings. No tokens or service-controlled workflow references.

use serde::Deserialize;

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    #[default]
    GithubActions,
    GcpCloudBuild,
    Buildx,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Builders {
    #[serde(default)]
    pub provider: Provider,
    pub github_actions: Option<Actions>,
    pub gcp_cloud_build: Option<GoogleBuild>,
    /// Retain access when rotating repositories or workflow pins.
    #[serde(default)]
    pub previous: Vec<Builders>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actions {
    /// A protected tag in a dedicated, trusted workflow repository.
    pub repository: String,
    pub tag: String,
    pub commit: String,
    /// A dedicated organization package under the workflow's owner.
    pub package: String,
    pub credentials: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub build_secrets: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoogleBuild {
    /// An optional authorized-user ADC file just for the build connection.
    pub credentials_file: Option<String>,
    pub project: String,
    pub region: String,
    pub builder_account: String,
    pub source_bucket: String,
    pub images_repository: String,
    #[serde(default)]
    pub build_secrets: Vec<String>,
    pub build_token_secret: Option<String>,
}
