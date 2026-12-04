//! The instance configuration (PRD §12). Only the keys the skeleton reads are
//! typed; the other §12 keys are accepted and ignored.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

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
}

/// `limits` (PRD §12): `ttl` from milestone 6; `stagings` is read by nothing
/// yet (milestone 8).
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
}

fn default_dockerfile() -> String {
    "Dockerfile".into()
}

impl Config {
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
}
