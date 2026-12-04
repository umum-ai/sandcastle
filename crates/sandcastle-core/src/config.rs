//! The instance configuration (PRD §12). Only the keys the skeleton reads are
//! typed; the other §12 keys are accepted and ignored.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::bundle::Iac;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub version: u32,
    /// Everything sandcastle may fetch.
    #[serde(default)]
    pub repos: Vec<String>,
    /// The accounts allowed to call; the local bearer token stands for the first.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Passed to the IaC run; only `TF_VAR_*` keys are honoured (PRD §11.1).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub stack: Stack,
    pub services: BTreeMap<String, Service>,
    #[serde(default)]
    pub limits: Limits,
    /// `iac` (PRD §9.2) as written: checked where it is used
    /// ([`Config::iac`]), so a bad value fails the up command applying it
    /// (and `serve`'s start), never a destroy or a reconciler pass.
    #[serde(default)]
    iac: Option<serde_yaml::Value>,
}

/// `limits` (PRD §12): `ttl` from milestone 6; `stagings` from milestone 10
/// (none: no limit), enforced at the admission of a create of a new name.
#[derive(Debug, Clone, Deserialize)]
pub struct Limits {
    #[serde(default)]
    pub stagings: Option<u64>,
    /// How long a staging lives after its last admitted create; 72h when absent.
    #[serde(default = "default_ttl", deserialize_with = "ttl")]
    pub ttl: Duration,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            stagings: None,
            ttl: default_ttl(),
        }
    }
}

fn default_ttl() -> Duration {
    Duration::from_secs(72 * 3600)
}

/// The longest TTL taken: ten years.
const MAX_TTL: Duration = Duration::from_secs(3650 * 86400);

/// A duration as `limits.ttl` gives it: a positive whole number and one unit
/// of `s`, `m`, `h` or `d` (`90s`, `2m`, `72h`).
pub fn parse_ttl(text: &str) -> Result<Duration> {
    let split = text.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
    let (digits, unit) = text.split_at(split);
    let unit = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => 0,
    };
    match digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit)) {
        Some(secs) if secs > 0 && Duration::from_secs(secs) <= MAX_TTL => {
            Ok(Duration::from_secs(secs))
        }
        _ => bail!(
            "limits.ttl: invalid duration {text:?}: a positive whole number and one of s, m, h, d \
             (e.g. 90s, 2m, 72h), at most 3650d"
        ),
    }
}

fn ttl<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Duration, D::Error> {
    let text = String::deserialize(deserializer)?;
    parse_ttl(&text).map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Stack {
    pub repo: String,
    pub path: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Service {
    pub repo: String,
    /// The service's OpenTofu module, a directory of its repository; laid
    /// out at `svc/<service>` beside the stack. Optional (a milestone-4
    /// config has none).
    #[serde(default)]
    pub module: Option<String>,
    pub build: Build,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Build {
    #[serde(default = "default_dockerfile")]
    pub dockerfile: String,
    #[serde(default)]
    pub target: Option<String>,
    /// What the build gives the stack (PRD §9.3): an image (the default) or
    /// the files of the target stage as assets.
    #[serde(default)]
    pub output: Output,
}

/// `build.output`: `image` (`images{svc}`) or `assets` (the stage's files,
/// pushed as an OCI artifact and pulled for the stack as `assets{svc}`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Output {
    #[default]
    Image,
    Assets,
}

impl Output {
    /// The output kind as the build key holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Output::Image => "image",
            Output::Assets => "assets",
        }
    }
}

fn default_dockerfile() -> String {
    "Dockerfile".into()
}

impl Config {
    /// The binary and version `iac` asks for; `None` (the default binary)
    /// without `iac` or its `version`. An error names the key at fault:
    /// `binary` is only `tofu` (its default), `version` a release version.
    pub fn iac(&self) -> Result<Option<Iac>> {
        let Some(iac) = self.iac.as_ref().filter(|iac| !iac.is_null()) else {
            return Ok(None);
        };
        let Some(map) = iac.as_mapping() else {
            bail!("iac: not a mapping of binary and version");
        };
        let field = |key: &str| -> Result<Option<String>> {
            match map.get(key) {
                None | Some(serde_yaml::Value::Null) => Ok(None),
                Some(serde_yaml::Value::String(text)) => Ok(Some(text.clone())),
                Some(other) => bail!(
                    "iac.{key}: {} is not a string",
                    serde_yaml::to_string(other)?.trim()
                ),
            }
        };
        let binary = field("binary")?.unwrap_or_else(|| "tofu".into());
        sandcastle_iac::release::check_binary(&binary).map_err(anyhow::Error::msg)?;
        let Some(version) = field("version")? else {
            return Ok(None);
        };
        sandcastle_iac::release::check_version(&version).map_err(anyhow::Error::msg)?;
        Ok(Some(Iac { binary, version }))
    }

    pub fn load(path: &Path) -> Result<Config> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        Config::parse(&text).with_context(|| format!("config {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config> {
        let config: Config = serde_yaml::from_str(text)?;
        if config.version != 1 {
            bail!("config version {} is not supported", config.version);
        }
        for repo in std::iter::once(&config.stack.repo)
            .chain(config.services.values().map(|service| &service.repo))
        {
            if !config.repos.contains(repo) {
                bail!("repository {repo} is not listed in `repos`");
            }
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str =
        "version: 1\nrepos: [o/infra]\nstack: {repo: o/infra, path: s}\nservices: {}\n";

    #[test]
    fn ttls() {
        for (text, secs) in [("90s", 90), ("2m", 120), ("72h", 259200), ("1d", 86400)] {
            assert_eq!(parse_ttl(text).unwrap().as_secs(), secs, "{text}");
        }
        for bad in [
            "", "72", "h", "0s", "-1h", "1.5h", "1h30m", "72H", " 72h", "3651d",
        ] {
            let error = parse_ttl(bad).unwrap_err().to_string();
            assert!(error.contains("limits.ttl"), "{bad}: {error}");
        }
        let config = Config::parse(&format!("{BASE}limits: {{stagings: 6, ttl: 90s}}\n")).unwrap();
        assert_eq!(config.limits.ttl.as_secs(), 90);
        assert_eq!(Config::parse(BASE).unwrap().limits.ttl.as_secs(), 72 * 3600);
        let error = Config::parse(&format!("{BASE}limits: {{ttl: 3 days}}\n")).unwrap_err();
        assert!(format!("{error:#}").contains("limits.ttl"), "{error:#}");
    }

    #[test]
    fn build_output_defaults_to_image() {
        let services = |text: &str| {
            Config::parse(&format!(
                "version: 1\nrepos: [o/infra, o/a]\nstack: {{repo: o/infra, path: s}}\nservices: {{a: {{repo: o/a, build: {text}}}}}\n"
            ))
            .map(|config| config.services["a"].build.output)
        };
        assert_eq!(services("{dockerfile: D}").unwrap(), Output::Image);
        assert_eq!(services("{output: image}").unwrap(), Output::Image);
        assert_eq!(
            services("{dockerfile: D, target: t, output: assets}").unwrap(),
            Output::Assets
        );
        assert!(services("{output: files}").is_err());
    }

    #[test]
    fn iac_is_checked_where_it_is_used() {
        let iac = |text: &str| Config::parse(&format!("{BASE}{text}")).unwrap().iac();
        assert_eq!(iac("").unwrap(), None);
        assert_eq!(iac("iac: {binary: tofu}\n").unwrap(), None);
        let want = Iac {
            binary: "tofu".into(),
            version: "1.12.13".into(),
        };
        assert_eq!(
            iac("iac: {binary: tofu, version: 1.12.13}\n").unwrap(),
            Some(want.clone())
        );
        assert_eq!(iac("iac: {version: \"1.12.13\"}\n").unwrap(), Some(want));
        for (bad, key) in [
            ("iac: {binary: terraform, version: 1.12.13}", "iac.binary"),
            ("iac: {binary: 3, version: 1.12.13}", "iac.binary"),
            ("iac: {binary: tofu, version: 1.12}", "iac.version"),
            (
                "iac: {binary: tofu, version: \"1.12.13/../x\"}",
                "iac.version",
            ),
            ("iac: tofu", "iac"),
        ] {
            let error = iac(&format!("{bad}\n")).unwrap_err().to_string();
            assert!(error.starts_with(key), "{bad}: {error}");
        }
    }
}
