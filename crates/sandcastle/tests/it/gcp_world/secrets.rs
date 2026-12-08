//! The adopter's secrets on the stand: the names the settings grant
//! (`cloud.gcp.env_secrets`) and configs whose `env_secrets` name some.

use super::CONFIG;

/// The secrets the stand's settings list as granted.
pub const GRANTED: [&str; 4] = ["demo-key", "other-key", "absent-key", "off-key"];

/// The branch of the control repository whose config ([`unreachable`])
/// a walk makes the default to pend it.
pub const UNREACHABLE: &str = "env-secrets";

/// `config` with `env_secrets` `mapping` (the entries of a YAML flow map).
pub fn mapped(config: &str, mapping: &str) -> String {
    config.replace("limits:", &format!("env_secrets: {{{mapping}}}\nlimits:"))
}

/// [`CONFIG`] naming a secret the settings do not grant (`elsewhere`) and
/// two they do (`absent-key`, `off-key`).
pub fn unreachable() -> String {
    let mapping = "TF_VAR_a: elsewhere, TF_VAR_b: absent-key, TF_VAR_c: off-key";
    mapped(CONFIG, mapping)
}
