//! The instance config (PRD §12), read from a local file in this milestone.

use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, bail};
use serde::{Deserialize, Deserializer};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub version: u32,
    pub cloud: Cloud,
    #[serde(default)]
    pub iac: Option<Iac>,
    /// The instance's public URL (no trailing `/`): the issuer and audience
    /// of its access tokens, and the prefix of the links it answers.
    #[serde(deserialize_with = "url")]
    pub public_url: String,
    /// GitHub accounts that may call the instance, checked on every call.
    pub allow: Vec<String>,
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
    #[serde(default)]
    pub repos: Vec<String>,
    /// Passed to the IaC run as its environment (`TF_VAR_…`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub stack: Stack,
    pub services: BTreeMap<String, Service>,
    #[serde(default)]
    pub limits: Limits,
}

/// PRD §12 `limits`; durations are written as `72h`, `2m`, `30s`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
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

fn default_ttl() -> Duration {
    Duration::from_secs(72 * 3600)
}

fn default_expiry_interval() -> Duration {
    Duration::from_secs(5 * 60)
}

fn default_stagings() -> usize {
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
    /// Directory the local adapter owns: store, sources, IaC state.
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
    pub binary: String,
    pub version: String,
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
    /// A directory of the service's repository holding its OpenTofu module,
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

/// What a build produces (PRD §9.3): an image, or an asset bundle (the
/// files of the `target` stage, pushed to its staging incarnation's
/// repository of the instance's registry as an OCI artifact). The kind is part of the build key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Output {
    #[default]
    Image,
    Assets,
}

impl Build {
    /// The build arguments for the staging `name`.
    pub fn args_for(&self, name: &str) -> BTreeMap<String, String> {
        self.args
            .iter()
            .map(|(k, v)| (k.clone(), v.replace("{name}", name)))
            .collect()
    }
}

/// A duration as `90s`, `1m30s`, `500ms` or `1h`.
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
    pub fn modules(&self) -> BTreeMap<String, bool> {
        let services = self.services.iter();
        services
            .map(|(n, s)| (n.clone(), s.module.is_some()))
            .collect()
    }

    /// The config of `text`, as `serve`, `reconcile`, `converge` and every
    /// test harness read it: refused on any problem [`Config::parse`] finds.
    /// A refusal does not name the file; whoever read it adds its path.
    pub fn from_yaml(text: &str) -> Result<Self, serde_yaml::Error> {
        let (config, problems) = Self::parse(text)?;
        match problems.is_empty() {
            true => Ok(config),
            false => Err(serde::de::Error::custom(problems.join("; "))),
        }
    }

    /// The config of `text` with the problems found beyond its form, each
    /// in the words [`Config::from_yaml`] refuses with (what `sandcastle
    /// validate` reports and goes on past); `Err` when it does not parse.
    pub fn parse(text: &str) -> Result<(Self, Vec<String>), serde_yaml::Error> {
        let config: Self = serde_yaml::from_str(text)?;
        let mut problems = Vec::new();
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

    /// What `serve` needs of the config beyond its parse, checked at its
    /// start before it opens anything, and by `sandcastle validate`:
    /// `cloud.local`, the local adapter's.
    pub fn local(&self) -> anyhow::Result<&LocalCloud> {
        self.cloud
            .local
            .as_ref()
            .context("the config has no cloud.local")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = "version: 1\ncloud: {adapter: local}\npublic_url: http://x/\nallow: []\ngithub: {url: x}\nrepos: [a/b, a/w, a/s]\nstack: {repo: a/b, path: s}\nservices: {}\n";

    #[test]
    fn the_public_url_is_an_http_url_kept_without_its_trailing_slash() {
        assert_eq!(Config::from_yaml(MINIMAL).unwrap().public_url, "http://x");
        for bad in ["public_url: x\n", "public_url: ftp://x\n", ""] {
            let text = MINIMAL.replace("public_url: http://x/\n", bad);
            assert!(Config::from_yaml(&text).is_err(), "{bad}");
        }
    }

    #[test]
    fn limits_default_to_72h_5m_and_6_stagings() {
        let config = Config::from_yaml(MINIMAL).unwrap();
        assert_eq!(config.limits.ttl, Duration::from_secs(72 * 3600));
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
}
