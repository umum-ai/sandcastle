//! The instance's two sources (PRD §12).
//!
//! They are its *instance settings* ([`Settings`]), a local file `serve`,
//! `reconcile` and `converge` start from, and the adopter's *config*
//! ([`Config`]), one file in the control repository the settings name, read
//! through [`providers::GitHub`] at the head of its default branch
//! ([`head`]).
//!
//! The settings hold what the instance needs to run: `cloud` (the adapter,
//! and for the local one its instance, data directory, registry and
//! registry container), `public_url`, `github`, `clients`,
//! `allow_http_client_ids`, `control` (the control repository and the
//! config file's path in it), `iac_releases` and `terraform_releases`
//! (where `OpenTofu`'s and Terraform's binaries are downloaded from). The approvers stay in `SANDCASTLE_APPROVERS`.
//! The config holds `allow`, `limits`, `repos`, `env`, `iac`, `stack` and
//! `services`.

use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, bail};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::{bundles::hex, providers};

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

/// The adopter's config (PRD §12): one file in the control repository.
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
    pub stack: Stack,
    pub services: BTreeMap<String, Service>,
    #[serde(default)]
    pub limits: Limits,
}

/// The id of a config: the first 16 hex of the SHA-256 of the file's bytes,
/// in the manner of trust's approval id.
#[must_use]
pub fn config_id(bytes: &[u8]) -> String {
    hex::encode(&Sha256::digest(bytes))[..16].to_owned()
}

/// The config file at the head of the control repository's default branch:
/// the commit it was read at and the file's bytes as they are there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Head {
    pub commit: String,
    pub bytes: Vec<u8>,
}

impl Head {
    /// The config id of these bytes ([`config_id`]).
    #[must_use]
    pub fn id(&self) -> String {
        config_id(&self.bytes)
    }
}

/// Reads the config file of `control` at the head of the control
/// repository's default branch through `github`.
///
/// It reads its default branch, the commit that branch points at, the file
/// at that commit. An error names the repository and, when it is missing,
/// the file.
///
/// # Errors
///
/// When GitHub fails, the default branch names no commit or the repository
/// has no such file at that commit.
pub async fn head(github: &dyn providers::GitHub, control: &Control) -> anyhow::Result<Head> {
    let repo = &control.repo;
    let branch = github.default_branch(repo).await?;
    let commit = github
        .resolve(repo, &branch)
        .await?
        .with_context(|| format!("the default branch {branch} of {repo} names no commit"))?;
    let bytes = github
        .file(repo, &commit, &control.path)
        .await?
        .with_context(|| format!("{repo} has no file {} at {commit}", control.path))?;
    Ok(Head { commit, bytes })
}

/// The current config, as the views show it: its id and the control
/// repository's commit it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CurrentConfig {
    pub id: String,
    pub commit: String,
}

/// The pending config: the control repository's file when it differs from
/// the current config.
///
/// Its id, its commit, a link to the file's content at
/// that commit on GitHub's web, and every problem `sandcastle validate`
/// reports on it as a config (none: it can be approved).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PendingConfig {
    pub id: String,
    pub commit: String,
    pub link: String,
    pub problems: Vec<String>,
}

/// The views of the configs (`GET /v1/config`, `sandcastle config`): the
/// current one (`None` while nothing is approved) and the pending one
/// (`None` when the file is the current config's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Configs {
    pub current: Option<CurrentConfig>,
    pub pending: Option<PendingConfig>,
}

/// The link to the file `path` of `repo` at `commit` on GitHub's web
/// (`github.web`, else `github.url`), each segment percent-encoded.
#[must_use]
pub fn file_link(github: &GitHub, repo: &str, commit: &str, path: &str) -> String {
    let web = github.web.as_deref().unwrap_or(&github.url);
    let segments = crate::staging::encode_path(path);
    format!(
        "{}/{repo}/blob/{commit}{segments}",
        web.trim_end_matches('/')
    )
}

/// PRD §12 `limits`; durations are written as `72h`, `2m`, `30s`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Limits {
    /// How long a staging lives after its create: `expires_at = created + ttl`.
    #[serde(default = "default_ttl", deserialize_with = "duration")]
    pub ttl: Duration,
    /// How often `serve` checks for stagings past their `expires_at` (PRD §7.5).
    #[serde(default = "default_expiry_interval", deserialize_with = "duration")]
    pub expiry_interval: Duration,
    /// How many stagings may be live (not destroyed; failed counts) at once: a
    /// create of a new or destroyed name past it is refused (PRD §7.4).
    #[serde(default = "default_stagings", deserialize_with = "positive")]
    pub stagings: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            ttl: default_ttl(),
            expiry_interval: default_expiry_interval(),
            stagings: default_stagings(),
        }
    }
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
}

#[derive(Debug, Clone, Deserialize)]
pub struct LocalCloud {
    /// Key of this instance (`EPIC_ID`); every container and image it creates is
    /// labelled `sandcastle-instance=<instance>`.
    pub instance: String,
    /// Directory the local adapter owns: store, sources, `IaC` state.
    pub data: String,
    /// `host:port` of the instance's OCI registry (the `Registry` of PRD §8),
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
    /// author of Sandcastle's replies: required once `serve` has a bot token.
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
}

/// What a build produces (PRD §9.3).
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
        // repos is everything Sandcastle may fetch (PRD §12): the stack's
        // and the services' own repositories too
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
mod tests {
    use super::*;

    const MINIMAL: &str = "version: 1\nallow: []\nrepos: [a/b, a/w, a/s]\nstack: {repo: a/b, path: s}\nservices: {}\n";
    const SETTINGS: &str = "version: 1\ncloud: {adapter: local}\npublic_url: http://x/\ngithub: {url: x}\ncontrol: {repo: a/c, path: sandcastle.yaml}\n";

    #[test]
    fn the_public_url_is_an_http_url_kept_without_its_trailing_slash() {
        let settings = Settings::from_yaml(SETTINGS).unwrap();
        assert_eq!(settings.public_url, "http://x");
        assert_eq!(settings.control.repo, "a/c");
        for bad in ["public_url: x\n", "public_url: ftp://x\n", ""] {
            let text = SETTINGS.replace("public_url: http://x/\n", bad);
            assert!(Settings::from_yaml(&text).is_err(), "{bad}");
        }
        let refusal = settings.local().unwrap_err().to_string();
        assert_eq!(refusal, "the instance settings have no cloud.local");
    }

    #[test]
    fn a_config_id_is_16_hex_of_the_sha256_of_the_files_bytes() {
        // printf 'version: 1\n' | sha256sum
        assert_eq!(config_id(b"version: 1\n"), "09bfcc6a14b83e21");
        let head = Head {
            commit: "c".into(),
            bytes: b"version: 1\n".to_vec(),
        };
        assert_eq!(head.id(), config_id(&head.bytes));
        let github = GitHub {
            url: "http://api".into(),
            web: Some("https://gh.test/".into()),
            client_id: None,
            bot: None,
        };
        let link = file_link(&github, "o/c", "abc", "dir/sand castle.yaml");
        assert_eq!(link, "https://gh.test/o/c/blob/abc/dir/sand%20castle.yaml");
    }

    #[test]
    fn limits_default_to_72h_5m_and_6_stagings() {
        let config = Config::from_yaml(MINIMAL).unwrap();
        assert_eq!(config.limits.ttl, Duration::from_hours(72));
        assert_eq!(config.limits.expiry_interval, Duration::from_secs(300));
        assert_eq!(config.limits.stagings, 6);
    }

    #[test]
    fn limits_read_durations() {
        let config = Config::from_yaml(&format!(
            "{MINIMAL}limits: {{ttl: 2m, expiry_interval: 30s, stagings: 3}}\n"
        ))
        .unwrap();
        assert_eq!(config.limits.ttl, Duration::from_secs(120));
        assert_eq!(config.limits.expiry_interval, Duration::from_secs(30));
        assert_eq!(config.limits.stagings, 3);
        for bad in [
            "stagings: 0",
            "stagings: -1",
            "stagings: 2m",
            "ttl: 3d",
            "ttl: 0s",
            "expiry_interval: 0s",
            "expiry_interval: 0m0ms",
            "expiry_interval: 18446744073709551615s1s",
        ] {
            assert!(
                Config::from_yaml(&format!("{MINIMAL}limits: {{{bad}}}\n")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_build_reads_target_and_templated_args_and_its_output() {
        let config = Config::from_yaml(&MINIMAL.replace(
            "services: {}",
            "services: {web: {repo: a/w, build: {dockerfile: d/Dockerfile, target: app, args: {URL: 'https://{name}.x/{name}', N: '1'}}}}",
        ))
        .unwrap();
        let build = &config.services["web"].build;
        assert_eq!(
            (build.dockerfile.as_str(), build.target.as_deref()),
            ("d/Dockerfile", Some("app"))
        );
        assert_eq!(build.output, Output::Image);
        let args = build.args_for("api-7");
        assert_eq!(args["URL"], "https://api-7.x/api-7");
        assert_eq!(args["N"], "1");
        let assets = |build: &str| {
            Config::from_yaml(&MINIMAL.replace(
                "services: {}",
                &format!("services: {{site: {{repo: a/s, build: {build}}}}}"),
            ))
        };
        let config = assets("{target: files, output: assets}").unwrap();
        assert_eq!(config.services["site"].build.output, Output::Assets);
        let refused = assets("{output: assets}").unwrap_err().to_string();
        assert!(
            refused.contains("services.site.build: output: assets needs a target"),
            "{refused}"
        );
        assert!(assets("{target: files, output: tarball}").is_err());
    }

    #[test]
    fn repos_lists_the_stacks_and_every_services_repository() {
        let services = "services: {web: {repo: a/w, build: {}}, site: {repo: a/s, build: {}}}";
        let text = MINIMAL.replace("services: {}", services);
        assert!(Config::from_yaml(&text).is_ok());
        let text = text.replace("repos: [a/b, a/w, a/s]", "repos: [a/w]");
        let refused = Config::from_yaml(&text).unwrap_err().to_string();
        let (config, problems) = Config::parse(&text).unwrap();
        assert_eq!(config.stack.repo, "a/b");
        assert_eq!(problems, std::slice::from_ref(&refused));
        assert!(
            refused
                .starts_with("repos does not list a/b (the stack's), a/s (the service site's): "),
            "{refused}"
        );
        assert!(Config::parse("version: [").is_err());
    }

    #[test]
    fn durations() {
        assert_eq!(parse_duration("30s").unwrap(), Duration::from_secs(30));
        assert_eq!(parse_duration("500ms").unwrap(), Duration::from_millis(500));
        assert_eq!(parse_duration("1h2m3s").unwrap(), Duration::from_secs(3723));
        for bad in [
            "",
            "30",
            "s",
            "3d",
            "-1s",
            "18446744073709551615m",
            "18446744073709551615h",
            "18446744073709551615s1s",
        ] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn iac_names_tofu_or_terraform_at_a_release_version() {
        let with = |iac: &str| Config::parse(&format!("{MINIMAL}iac: {iac}\n")).unwrap().1;
        for good in [
            "{binary: tofu, version: 1.12.0}",
            "{binary: tofu, version: 1.10.0-rc1}",
            "{binary: terraform, version: 1.14.3}",
        ] {
            assert_eq!(with(good), Vec::<String>::new(), "{good}");
        }
        let problems = with("{binary: kubectl, version: 1.12.0}");
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0].starts_with("iac.binary: \"kubectl\""),
            "{problems:?}"
        );
        for bad in [
            "latest",
            "v1.12.0",
            "1.12",
            "1.12.0-",
            "1.12.0-rc_1",
            "1..0",
            "1.2.3.4",
        ] {
            let problems = with(&format!("{{binary: tofu, version: {bad}}}"));
            assert_eq!(problems.len(), 1, "{bad}");
            assert!(
                problems[0].starts_with(&format!("iac.version: \"{bad}\"")),
                "{problems:?}"
            );
        }
    }
}
