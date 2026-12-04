//! The instance configuration (PRD §12). Only the keys the skeleton reads are
//! typed; the other §12 keys are accepted and ignored.

use std::collections::BTreeMap;
use std::path::Path;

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
