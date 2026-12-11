//! The config's `env_secrets` and `build_secrets` checked offline (PRD
//! §11.1, §12): each variable one the `IaC` run's environment may hold,
//! each secret a name the instance can look up, each build secret a
//! service names one the config maps.

use std::collections::BTreeMap;

use super::Config;

/// The provider credentials an `IaC` run's environment may hold beside
/// `TF_VAR_*` (PRD §11.1): a closed list.
pub const PROVIDER_CREDENTIALS: &[&str] = &[
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "ARM_CLIENT_ID",
    "ARM_CLIENT_SECRET",
    "ARM_SUBSCRIPTION_ID",
    "ARM_TENANT_ID",
    "CLOUDFLARE_API_TOKEN",
    "DATADOG_API_KEY",
    "DATADOG_APP_KEY",
    "DIGITALOCEAN_TOKEN",
    "GITHUB_TOKEN",
    "HCLOUD_TOKEN",
    "VAULT_TOKEN",
];

/// Whether `var` may reach the `IaC` run (PRD §11.1): `TF_VAR_<name>`, the
/// name an identifier of the stack's variable (a letter or `_`, then
/// letters, digits, `_` and `-`), or one of [`PROVIDER_CREDENTIALS`].
#[must_use]
pub fn reaches_iac(var: &str) -> bool {
    let name = |n: &str| {
        n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && n.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
    };
    var.strip_prefix("TF_VAR_").is_some_and(name) || PROVIDER_CREDENTIALS.contains(&var)
}

/// The source of a build secret that is no secret of the adopter's: on
/// Google Cloud a token of the builder's identity minted for each build; on
/// the local adapter a name of the env file like any other.
pub const BUILDER_ACCESS_TOKEN: &str = "builder-access-token";

/// Whether `name` is a secret's name: 1 to 255 of letters, digits, `_` and
/// `-`, as Secret Manager names a secret.
#[must_use]
pub fn secret_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// The problems of `config`'s `env_secrets`, in the words `sandcastle
/// validate` and an approval give.
pub(super) fn problems(config: &Config) -> Vec<String> {
    let mut problems = Vec::new();
    for (var, secret) in &config.env_secrets {
        if !reaches_iac(var) {
            problems.push(format!(
                "env_secrets.{var}: the IaC run's environment holds only TF_VAR_<name> (a letter or _, then letters, digits, _ and -) and the provider credentials {}",
                PROVIDER_CREDENTIALS.join(", ")
            ));
        }
        if !secret_name(secret) {
            problems.push(format!(
                "env_secrets.{var}: {secret:?} is not a secret's name: 1 to 255 letters, digits, _ and -"
            ));
        }
        if config.env.contains_key(var) {
            problems.push(format!(
                "env_secrets.{var}: env sets it too: a variable takes its value from one of them"
            ));
        }
    }
    for (id, source) in &config.build_secrets {
        if !secret_name(id) {
            problems.push(format!(
                "build_secrets.{id}: not a build secret's id: 1 to 255 letters, digits, _ and -"
            ));
        }
        if !secret_name(source) {
            problems.push(format!(
                "build_secrets.{id}: {source:?} is not a secret's name: 1 to 255 letters, digits, _ and -"
            ));
        }
    }
    for (svc, service) in &config.services {
        for id in &service.build.secrets {
            if !config.build_secrets.contains_key(id) {
                problems.push(format!(
                    "services.{svc}.build.secrets: {id:?} is not an id of build_secrets"
                ));
            }
        }
    }
    problems
}

impl Config {
    /// The build secrets of the service `svc`, each id with its source.
    ///
    /// # Errors
    ///
    /// When `svc` is no service, or names an id `build_secrets` lacks
    /// (a problem no approved config has).
    pub fn build_secrets_of(&self, svc: &str) -> anyhow::Result<BTreeMap<String, String>> {
        let service = self.services.get(svc);
        let service =
            service.ok_or_else(|| anyhow::anyhow!("service {svc} is not in the config"))?;
        let ids = service.build.secrets.iter();
        ids.map(|id| {
            let source = self.build_secrets.get(id).ok_or_else(|| {
                anyhow::anyhow!("the build secret {id} of {svc} is not in build_secrets")
            })?;
            Ok((id.clone(), source.clone()))
        })
        .collect()
    }
}
