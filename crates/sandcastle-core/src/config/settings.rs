//! The instance settings: the local file `serve`, `reconcile` and `converge`
//! start from.

use std::collections::BTreeMap;

use anyhow::Context;
use serde::{Deserialize, de::IntoDeserializer};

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
    /// Pre-registered OAuth clients for the authorization code flow.
    /// HTTP and HTTPS client ids identify metadata documents instead.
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

    /// `cloud.gcp`, the `gcp` adapter's settings.
    ///
    /// # Errors
    ///
    /// When `cloud.gcp` is missing or the workflow settings are invalid.
    pub fn gcp(&self) -> anyhow::Result<&GcpCloud> {
        let gcp = self
            .cloud
            .gcp
            .as_deref()
            .context("the instance settings have no cloud.gcp")?;
        if let ImageBuilder::GithubActions(actions) = &gcp.image_builder {
            let part = |s: &str| {
                !matches!(s, "" | "." | "..")
                    && s.bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            };
            anyhow::ensure!(
                actions
                    .repo
                    .split_once('/')
                    .is_some_and(|(owner, repo)| part(owner) && part(repo))
                    && actions.branch.split('/').all(part),
                "image_builder defaults to github_actions and requires repo (owner/repo), branch and token_secret, or set kind to cloud_build"
            );
            let token = &actions.token_secret;
            anyhow::ensure!(
                super::secret_name(token)
                    && !gcp.env_secrets.contains(token)
                    && !gcp.build_secrets.contains(token)
                    && gcp.build_token_secret.as_ref() != Some(token),
                "image_builder.token_secret must name a dedicated Secret Manager secret"
            );
        }
        Ok(gcp)
    }
}
/// The project, region and resources in `cloud.gcp`, populated from
/// the outputs of `bootstrap/gcp`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcpCloud {
    pub project: String,
    pub region: String,
    /// The directory of the secret files (`sandcastle-local`'s names), each
    /// a link to the Secret Manager secret Cloud Run mounts.
    pub secrets: String,
    /// The Store's bucket; its `trust/`, `config/`, `roots/` and `replies/`
    /// the converge identity cannot write.
    pub store_bucket: String,
    /// The bucket of the stagings' `IaC` states.
    pub state_bucket: String,
    /// The Artifact Registry repository of the stagings' images.
    pub images_repository: String,
    /// Selects the image builder. Asset bundles always use Cloud Build.
    #[serde(default)]
    pub image_builder: ImageBuilder,
    /// The bucket where the builders read pinned source archives.
    pub source_bucket: String,
    /// The value of the label `sandcastle-instance` on what the instance
    /// makes: the bootstrap's prefix.
    pub instance: String,
    /// The Cloud Run job whose executions run `converge`.
    pub converge_job: String,
    /// The Cloud Run job whose executions run the long-lived roots' plans,
    /// applies and drift plans.
    pub roots_job: String,
    /// The Cloud Run job whose executions run `sandcastle reconcile`: on
    /// the tick, and when a pass is due at once.
    pub reconcile_job: String,
    /// The service account email for requests and reconciliation. Of the
    /// instance's identities, only this one can write approvals.
    pub service_account: String,
    /// The account that runs staging deployments.
    pub deployer_account: String,
    /// The account that runs Cloud Build.
    pub builder_account: String,
    /// The account for staging services and migrations.
    pub runtime_account: String,
    /// The account for planning and applying long-lived roots.
    pub roots_account: String,
    /// The adopter's Secret Manager secrets of the project that
    /// `bootstrap/gcp` granted the deployer (and `serve` their metadata):
    /// those a config's `env_secrets` may name.
    #[serde(default)]
    pub env_secrets: Vec<String>,
    /// The adopter's Secret Manager secrets of the project that
    /// `bootstrap/gcp` granted the builder (`secretAccessor`) and the
    /// deployer and `serve` their metadata: those a config's
    /// `build_secrets` may name, beside `builder-access-token`.
    #[serde(default)]
    pub build_secrets: Vec<String>,
    /// The instance's token secret (`<prefix>-build-token`), made with no
    /// version: each build that names `builder-access-token` reads its
    /// minted token from a version the deployer adds there and destroys
    /// when the build ends.
    #[serde(default)]
    pub build_token_secret: Option<String>,
    /// The shared states a config's `read_state` may name, each
    /// `gs://<bucket>/<prefix>` (the `gcs` backend's
    /// `<prefix>/default.tfstate`), on which `bootstrap/gcp` granted read
    /// to `serve` and the deployer, and nothing more.
    #[serde(default)]
    pub read_state: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "BTreeMap<String, String>")]
pub enum ImageBuilder {
    CloudBuild,
    GithubActions(Actions),
}

impl Default for ImageBuilder {
    fn default() -> Self {
        // Settings::gcp checks the required workflow details before use.
        Self::GithubActions(Actions::default())
    }
}

impl TryFrom<BTreeMap<String, String>> for ImageBuilder {
    type Error = String;

    fn try_from(mut fields: BTreeMap<String, String>) -> Result<Self, Self::Error> {
        match fields.remove("kind").as_deref() {
            Some("cloud_build") if fields.is_empty() => Ok(Self::CloudBuild),
            Some("cloud_build") => Err("cloud_build takes no workflow settings".into()),
            None | Some("github_actions") if fields.is_empty() => Ok(Self::default()),
            None | Some("github_actions") => Actions::deserialize(fields.into_deserializer())
                .map(Self::GithubActions)
                .map_err(|e: serde::de::value::Error| format!("image_builder github_actions: {e}")),
            Some(kind) => Err(format!("unknown image_builder kind {kind}")),
        }
    }
}

/// The trusted workflow repository and its separate dispatch credential.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actions {
    pub repo: String,
    pub branch: String,
    pub token_secret: String,
}
