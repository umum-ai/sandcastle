//! The instance config (PRD §12), read from a local file in this milestone.

use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    pub version: u32,
    pub cloud: Cloud,
    #[serde(default)]
    pub iac: Option<Iac>,
    /// GitHub accounts that may call the instance.
    pub allow: Vec<String>,
    /// Local only: the bearer token of each account (account → token). Only a
    /// token of an account in `allow` is accepted.
    #[serde(default)]
    pub tokens: BTreeMap<String, String>,
    pub github: GitHub,
    #[serde(default)]
    pub repos: Vec<String>,
    /// Passed to the IaC run as its environment (`TF_VAR_…`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub stack: Stack,
    pub services: BTreeMap<String, Service>,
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
}

#[derive(Debug, Clone, Deserialize)]
pub struct Build {
    #[serde(default = "default_dockerfile")]
    pub dockerfile: String,
}

fn default_dockerfile() -> String {
    "Dockerfile".into()
}

impl Config {
    pub fn from_yaml(text: &str) -> Result<Self, serde_yaml::Error> {
        serde_yaml::from_str(text)
    }

    /// The account the token belongs to, if that account is allowed.
    pub fn account_for_token(&self, token: &str) -> Option<&str> {
        self.tokens
            .iter()
            .find(|(account, t)| {
                constant_time_eq(t.as_bytes(), token.as_bytes()) && self.allow.contains(account)
            })
            .map(|(account, _)| account.as_str())
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
