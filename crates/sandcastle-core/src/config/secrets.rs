//! The config's `env_secrets` checked offline (PRD §11.1, §12): each
//! variable one the `IaC` run's environment may hold, each secret a name
//! the instance can look up.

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
/// name a letter or `_` then letters, digits and `_`, or one of
/// [`PROVIDER_CREDENTIALS`].
///
/// The whole of it is a name a POSIX shell
/// assigns, so an import command sets it in its environment, never as an
/// argument (and a variable of a hyphenated name takes no env secret).
#[must_use]
pub fn reaches_iac(var: &str) -> bool {
    let name = |n: &str| {
        n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    var.strip_prefix("TF_VAR_").is_some_and(name) || PROVIDER_CREDENTIALS.contains(&var)
}

/// Whether `name` is a secret's name: 1 to 255 of letters, digits, `_` and
/// `-`, as Secret Manager names a secret (and so a word no shell or `sed`
/// pattern treats specially).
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
                "env_secrets.{var}: the IaC run's environment holds only TF_VAR_<name> (a letter or _, then letters, digits and _) and the provider credentials {}",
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
    problems
}
