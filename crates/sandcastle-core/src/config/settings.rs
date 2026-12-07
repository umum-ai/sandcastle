//! The instance settings: the local file `serve`, `reconcile` and `converge`
//! start from.

use anyhow::Context;
use serde::Deserialize;

use super::{Client, Cloud, GitHub, LocalCloud, url};

/// The instance settings: a local file, written at install.
#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
    pub version: u32,
    pub cloud: Cloud,
    /// The instance's public URL (no trailing `/`): the issuer and audience
    /// of its access tokens, and the prefix of the links it answers.
    #[serde(deserialize_with = "url")]
    pub public_url: String,
    pub github: GitHub,
    /// The OAuth clients pre-registered for the authorization code flow
    /// (PRD §11.2), looked up by any client id that is not an `http://` or
    /// `https://` URL (those are the URLs of metadata documents).
    #[serde(default)]
    pub clients: Vec<Client>,
    /// Whether a client id may be a plain `http://` URL of its metadata
    /// document (the stand's); else only `https://` ones are fetched.
    #[serde(default)]
    pub allow_http_client_ids: bool,
    /// Where the config is: the control repository and the file's path in it.
    pub control: Control,
    /// The release source `OpenTofu` is downloaded from
    /// (`<source>/v<version>/<file>`, as `OpenTofu`'s GitHub releases lay them
    /// out); unset: [`crate::binaries::OFFICIAL`].
    #[serde(default = "official_releases")]
    pub iac_releases: String,
    /// The release source Terraform is downloaded from
    /// (`<source>/<version>/<file>`, as `HashiCorp`'s releases lay them out);
    /// unset: [`crate::binaries::TERRAFORM_OFFICIAL`].
    #[serde(default = "terraform_releases")]
    pub terraform_releases: String,
}

fn official_releases() -> String {
    crate::binaries::OFFICIAL.into()
}

fn terraform_releases() -> String {
    crate::binaries::TERRAFORM_OFFICIAL.into()
}

/// The control repository (`owner/name`) and the path of the config file in
/// it, read at the head of its default branch.
#[derive(Debug, Clone, Deserialize)]
pub struct Control {
    pub repo: String,
    pub path: String,
}

impl Settings {
    /// The settings of `text`; a refusal does not name the file.
    ///
    /// # Errors
    ///
    /// When the text does not parse as settings.
    pub fn from_yaml(text: &str) -> Result<Self, serde_yaml::Error> {
        serde_yaml::from_str(text)
    }

    /// What `serve` needs of the settings beyond their parse, checked at its
    /// start before it opens anything: `cloud.local`, the local adapter's.
    ///
    /// # Errors
    ///
    /// When the settings have no `cloud.local`.
    pub fn local(&self) -> anyhow::Result<&LocalCloud> {
        self.cloud
            .local
            .as_ref()
            .context("the instance settings have no cloud.local")
    }
}
