//! Installation settings and version-controlled configuration.
//!
//! They are its *instance settings* ([`Settings`]), a local file `serve`,
//! `reconcile` and `converge` start from, and the adopter's *config*
//! ([`Config`]), one file in the control repository the settings name, read
//! through [`crate::providers::GitHub`] at the head of its default branch
//! ([`head()`]).
//!
//! The settings hold what the instance needs to run: `cloud` (the adapter,
//! and for the local one its instance, data directory, registry and
//! registry container; for `gcp` its project, region and the names of what
//! `bootstrap/gcp` made), `public_url`, `github`, `clients`,
//! `allow_http_client_ids`, `control` (the control repository and the
//! config file's path in it), `iac_releases` and `terraform_releases`
//! (where `OpenTofu`'s and Terraform's binaries are downloaded from). The approvers stay in `SANDCASTLE_APPROVERS`.
//! The config holds `allow`, `limits`, `repos`, `env`, `env_secrets`,
//! `build_secrets`, `read_state`, `iac`, `stack`, `services` and `roots`.

use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, bail};
use serde::{Deserialize, Deserializer};

pub use head::{Configs, CurrentConfig, Head, PendingConfig, config_id, file_link, head};
pub use read_state::state_source;
pub use roots::{Root, Roots};
pub use secrets::{BUILDER_ACCESS_TOKEN, PROVIDER_CREDENTIALS, reaches_iac, secret_name};
pub use settings::{Actions, Control, GcpCloud, ImageBuilder, Settings};

mod head;
mod read_state;
pub mod roots;
mod secrets;
mod settings;
mod timeouts;

/// The adopter's config takes effect only after approval.
#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub iac: Option<Iac>,
    /// GitHub accounts that may run staging operations, checked on every call.
    pub allow: Vec<String>,
    #[serde(default)]
    pub repos: Vec<String>,
    /// Passed to the `IaC` run as its environment (`TF_VAR_…`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Variables of the `IaC` run's environment, each mapped to the name of
    /// a secret the instance reads afresh for each run. Only names persist.
    #[serde(default)]
    pub env_secrets: BTreeMap<String, String>,
    /// The build secrets a service's `build.secrets` may name, each id
    /// mapped to its source: a secret the instance reaches, or
    /// `builder-access-token`. A build gets each as a `BuildKit` secret;
    /// no value is kept, and none is part of a build key.
    #[serde(default)]
    pub build_secrets: BTreeMap<String, String>,
    /// The long-lived states whose outputs the stack reads, in config
    /// order: each a source the instance settings list. A run gets a file
    /// of each one's outputs only; nothing a run does reaches the source.
    #[serde(default)]
    pub read_state: Vec<String>,
    pub stack: Stack,
    pub services: BTreeMap<String, Service>,
    #[serde(default, deserialize_with = "timeouts::read")]
    pub limits: Limits,
    /// The long-lived infrastructure roots in configuration order.
    #[serde(default)]
    pub roots: Roots,
}

/// Staging limits. Write durations as `72h`, `2m` or `30s`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Limits {
    /// How long a staging lives after its create: `expires_at = created + ttl`.
    #[serde(default = "default_ttl", deserialize_with = "duration")]
    pub ttl: Duration,
    /// Interval between reconciler passes when `serve` runs the loop.
    #[serde(default = "default_expiry_interval", deserialize_with = "duration")]
    pub expiry_interval: Duration,
    /// Maximum duration of one staging execution.
    #[serde(default = "default_hard_timeout", deserialize_with = "timeouts::hard")]
    pub hard_timeout: Duration,
    /// Offset from the same start. Zero denotes omission during parsing only.
    #[serde(default, deserialize_with = "timeouts::soft")]
    pub soft_timeout: Duration,
    /// A create needs a free slot unless it updates a live staging.
    /// Failed stagings and those waiting for a human still occupy a slot.
    #[serde(default = "default_stagings", deserialize_with = "positive")]
    pub stagings: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            hard_timeout: default_hard_timeout(),
            soft_timeout: default_hard_timeout()
                .checked_sub(timeouts::RESERVE)
                .expect("default hard timeout covers the shutdown reserve"),
            ttl: default_ttl(),
            expiry_interval: default_expiry_interval(),
            stagings: default_stagings(),
        }
    }
}

const fn default_hard_timeout() -> Duration {
    Duration::from_hours(1)
}

const fn default_ttl() -> Duration {
    Duration::from_hours(72)
}

const fn default_expiry_interval() -> Duration {
    Duration::from_mins(5)
}

const fn default_stagings() -> usize {
    6
}

fn positive<'de, D: Deserializer<'de>>(d: D) -> Result<usize, D::Error> {
    match usize::deserialize(d)? {
        0 => Err(serde::de::Error::custom("must not be zero")),
        n => Ok(n),
    }
}

fn duration<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let text = String::deserialize(d)?;
    match parse_duration(&text) {
        // A zero interval would spin the expiry check; a zero TTL would expire every staging at birth.
        Ok(Duration::ZERO) => Err(serde::de::Error::custom(format!(
            "duration {text:?}: must not be zero"
        ))),
        Ok(d) => Ok(d),
        Err(e) => Err(serde::de::Error::custom(format!("duration {text:?}: {e}"))),
    }
}

fn url<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let text = String::deserialize(d)?;
    if !(text.starts_with("http://") || text.starts_with("https://")) {
        return Err(serde::de::Error::custom(format!(
            "public_url {text:?}: an http:// or https:// URL"
        )));
    }
    Ok(text.trim_end_matches('/').into())
}

#[derive(Debug, Clone, Deserialize)]
pub struct Cloud {
    pub adapter: String,
    #[serde(default)]
    pub local: Option<LocalCloud>,
    #[serde(default)]
    pub gcp: Option<Box<GcpCloud>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LocalCloud {
    /// Key of this instance (`EPIC_ID`); every container and image it creates is
    /// labelled `sandcastle-instance=<instance>`.
    pub instance: String,
    /// Directory the local adapter owns: store, sources, `IaC` state.
    pub data: String,
    /// `host:port` of the instance's OCI registry,
    /// spoken to over plain HTTP with no authentication: asset bundles are
    /// pushed to and pulled from it. `stack-up` starts one per `EPIC_ID`.
    #[serde(default)]
    pub registry: Option<String>,
    /// The registry's container (`stack-up` names it
    /// `sandcastle-registry-<instance>`), which a reclamation of the
    /// registry's stored bytes stops and starts again. Beside it, by name:
    /// - `<registry_container>-gate`, the instance's registry gate: a
    ///   created, never started container, labelled
    ///   `sandcastle-instance=<instance>`, `sandcastle-gate=<kind>` (`reclaim`
    ///   for a reclamation, `stack-up` for the stand's script) and
    ///   `sandcastle-gate-holder=<pid>@<start>` (the holder's process, as
    ///   the local `Executor` names one). It is taken by `docker create
    ///   --name` (atomic: a second create fails) and released by `docker rm
    ///   -v` of the id the create gave (-v: made from the registry's image,
    ///   it has an anonymous volume). A reclamation holds it from before it
    ///   stops the registry until the registry answers again; `stack-up`
    ///   holds it, in a worker that outlives a killed `stack-up` and names
    ///   itself as holder, while it decides to start a stopped registry and
    ///   starts it, and while it removes a stand to start it anew; it leaves
    ///   the registry and the stand alone while another holds it. A
    ///   `stack-up` gate whose holder is dead may be removed by its id by
    ///   anyone; a `reclaim` gate only by the taker of its reclamation.
    /// - `<registry_container>-collector`, the collector, labelled
    ///   `sandcastle-instance=<instance>`.
    ///
    /// `stack-down` removes all three with the instance's labelled objects.
    #[serde(default)]
    pub registry_container: Option<String>,
    /// The instance's env file of secrets (`NAME=value` lines, the
    /// instance's own, like its secret area): the secrets a config's
    /// `env_secrets` may name. A relative path is read from the directory
    /// of the settings file. Unset: the instance reaches none.
    #[serde(default)]
    pub env_file: Option<String>,
    /// The state files a config's `read_state` may name, by absolute
    /// path: shared states the instance reads and never writes.
    #[serde(default)]
    pub read_state: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Iac {
    /// `tofu` or `terraform`.
    pub binary: String,
    /// A release's version ([`release_version`]); a YAML number (`1.12`)
    /// is read as its text, to be named as a problem.
    #[serde(deserialize_with = "scalar")]
    pub version: String,
}

fn scalar<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    match serde_yaml::Value::deserialize(d)? {
        serde_yaml::Value::String(s) => Ok(s),
        serde_yaml::Value::Number(n) => Ok(n.to_string()),
        _ => Err(serde::de::Error::custom(
            "expected a version such as 1.12.0",
        )),
    }
}

/// Whether `version` is of a release's form: `MAJOR.MINOR.PATCH`, optionally
/// followed by `-` and a pre-release of letters, digits and dots
/// (`1.12.0`, `1.10.0-rc1`), with no `v` before it.
#[must_use]
pub fn release_version(version: &str) -> bool {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let numbers: Vec<_> = core.split('.').collect();
    numbers.len() == 3
        && numbers
            .iter()
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.')
        })
}

#[derive(Debug, Clone, Deserialize)]
pub struct GitHub {
    /// Base URL of the GitHub REST API (the fake GitHub locally).
    pub url: String,
    /// Base URL of GitHub's web, where `login/oauth/authorize` and
    /// `login/oauth/access_token` live (`https://github.com`; the fake GitHub
    /// locally); unset: `url`.
    #[serde(default)]
    pub web: Option<String>,
    /// The client id of the GitHub App whose user authorization is the
    /// upstream leg of the browser flow. Its client secret is a secret of the
    /// adapter's secret area, never of this file.
    #[serde(default)]
    pub client_id: Option<String>,
    /// The login of the GitHub App's bot account (`<app-slug>[bot]`), the
    /// author of Sandcastle's replies: required by `serve` and `reconcile`.
    #[serde(default)]
    pub bot: Option<String>,
}

/// A public OAuth client, pre-registered: its id, the name the consent page
/// shows and the redirect URIs it may use (matched exactly).
#[derive(Debug, Clone, Deserialize)]
pub struct Client {
    pub id: String,
    pub name: String,
    pub redirect_uris: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Stack {
    pub repo: String,
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Service {
    pub repo: String,
    pub build: Build,
    /// A directory of the service's repository holding its `OpenTofu` module,
    /// which the stack calls as `../svc/<name>`: a trust component of its
    /// own (role `service`), read at the commit the staging resolved for
    /// the service.
    #[serde(default)]
    pub module: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Build {
    /// Relative to the repository's root, the build context.
    #[serde(default = "default_dockerfile")]
    pub dockerfile: String,
    #[serde(default)]
    pub target: Option<String>,
    /// Build arguments; `{name}` in a value becomes the staging's name.
    #[serde(default)]
    pub args: BTreeMap<String, String>,
    #[serde(default)]
    pub output: Output,
    /// The ids of the config's `build_secrets` the build gets as `BuildKit`
    /// secrets (`RUN --mount=type=secret,id=<id>`).
    #[serde(default)]
    pub secrets: Vec<String>,
}

/// What a service build produces.
///
/// It is an image, or an asset bundle (the files of the `target` stage,
/// pushed to its staging incarnation's repository of the instance's
/// registry as an OCI artifact). The kind is part of the build key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    #[default]
    Image,
    Assets,
}

/// The placeholder in a build argument for the staging's name.
const NAME: &str = "{name}";

impl Build {
    /// The build arguments for the staging `name`.
    #[must_use]
    pub fn args_for(&self, name: &str) -> BTreeMap<String, String> {
        self.args
            .iter()
            .map(|(k, v)| (k.clone(), v.replace(NAME, name)))
            .collect()
    }
}

/// A duration as `90s`, `1m30s`, `500ms` or `1h`.
///
/// # Errors
///
/// When the text is empty, a number or a unit is missing or unknown (the
/// units are `ms`, `s`, `m` and `h`), or the duration is too long.
pub fn parse_duration(text: &str) -> anyhow::Result<Duration> {
    let mut total = Duration::ZERO;
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let number: u64 = rest[..digits].parse().context("a number")?;
        rest = &rest[digits..];
        let unit = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let part = match &rest[..unit] {
            "ms" => Some(Duration::from_millis(number)),
            "s" => Some(Duration::from_secs(number)),
            "m" => number.checked_mul(60).map(Duration::from_secs),
            "h" => number.checked_mul(3600).map(Duration::from_secs),
            other => bail!("unit {other:?}"),
        };
        total = part
            .and_then(|part| total.checked_add(part))
            .context("too long")?;
        rest = &rest[unit..];
    }
    if text.is_empty() {
        bail!("empty");
    }
    Ok(total)
}

fn default_dockerfile() -> String {
    "Dockerfile".into()
}

impl Config {
    /// Each service's name, with whether it has a `module` (what the
    /// stack's closure needs to read its `../svc/<name>` calls).
    #[must_use]
    pub fn modules(&self) -> BTreeMap<String, bool> {
        let services = self.services.iter();
        services
            .map(|(n, s)| (n.clone(), s.module.is_some()))
            .collect()
    }

    /// The config of `text`, as `serve`, `reconcile`, `converge` and every
    /// test harness read the control repository's file: refused on any
    /// problem [`Config::parse`] finds.
    /// A refusal does not name the file; whoever read it adds its path.
    ///
    /// # Errors
    ///
    /// When the text does not parse or [`Config::parse`] finds a problem.
    pub fn from_yaml(text: &str) -> Result<Self, serde_yaml::Error> {
        let (config, problems) = Self::parse(text)?;
        if problems.is_empty() {
            Ok(config)
        } else {
            Err(serde::de::Error::custom(problems.join("; ")))
        }
    }

    /// The config of `text` with the problems found beyond its form, each
    /// in the words [`Config::from_yaml`] refuses with (what `sandcastle
    /// validate` reports and goes on past); `Err` when it does not parse.
    ///
    /// # Errors
    ///
    /// When the text does not parse as a config.
    pub fn parse(text: &str) -> Result<(Self, Vec<String>), serde_yaml::Error> {
        let config: Self = serde_yaml::from_str(text)?;
        let mut problems = Vec::new();
        if let Some(Iac { binary, version }) = &config.iac {
            if !matches!(binary.as_str(), "tofu" | "terraform") {
                problems.push(format!(
                    "iac.binary: {binary:?} is not an IaC binary Sandcastle runs: tofu or terraform"
                ));
            }
            if !release_version(version) {
                problems.push(format!(
                    "iac.version: {version:?} is not a release's version: MAJOR.MINOR.PATCH, optionally -<pre-release> (1.12.0, 1.10.0-rc1), without a v"
                ));
            }
        }
        for (svc, service) in &config.services {
            let build = &service.build;
            if build.output == Output::Assets && build.target.is_none() {
                problems.push(format!(
                    "services.{svc}.build: output: assets needs a target, the stage whose files are exported"
                ));
            }
        }
        problems.extend(secrets::problems(&config));
        problems.extend(read_state::problems(&config));
        problems.extend(roots::problems(&config.roots, &config.repos));
        // The fetch allowlist also covers the stack and the services themselves.
        let stack = std::iter::once((config.stack.repo.as_str(), "the stack's".to_owned()));
        let services = config
            .services
            .iter()
            .map(|(name, s)| (s.repo.as_str(), format!("the service {name}'s")));
        let unlisted: Vec<_> = stack
            .chain(services)
            .filter(|(repo, _)| !config.repos.iter().any(|r| r == repo))
            .map(|(repo, whose)| format!("{repo} ({whose})"))
            .collect();
        if !unlisted.is_empty() {
            problems.push(format!(
                "repos does not list {}: it lists every repository Sandcastle may fetch, the stack's and each service's included",
                unlisted.join(", ")
            ));
        }
        Ok((config, problems))
    }
}

#[cfg(test)]
mod tests;
