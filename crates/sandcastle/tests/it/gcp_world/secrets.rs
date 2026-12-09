//! The adopter's secrets on the stand: the names the settings grant
//! (`cloud.gcp.env_secrets`, `cloud.gcp.build_secrets`), the token secret,
//! and configs whose `env_secrets` or `build_secrets` name some.

use super::CONFIG;

/// The secrets the stand's settings list as granted.
pub const GRANTED: [&str; 4] = ["demo-key", "other-key", "absent-key", "off-key"];

/// The build secrets the stand's settings list as granted the builder.
pub const BUILD_GRANTED: [&str; 3] = ["demo-pkg", "demo-npm", "absent-pkg"];

/// The stand's token secret (`cloud.gcp.build_token_secret`), made with no
/// version.
pub const TOKEN_SECRET: &str = "sc-build-token";

/// `config` with `build_secrets` `mapping` (the entries of a YAML flow
/// map), the service `svc` building with the secrets `ids`.
pub fn built_with(config: &str, svc: &str, ids: &str, mapping: &str) -> String {
    let entry = format!("{svc}: {{repo: demo/{svc}, build: {{");
    assert!(config.contains(&entry), "{config}");
    let config = config.replace(&entry, &format!("{entry}secrets: [{ids}], "));
    config.replace("limits:", &format!("build_secrets: {{{mapping}}}\nlimits:"))
}

/// The branch of the control repository whose config
/// ([`build_unreachable`]) a walk makes the default to pend it.
pub const BUILD_UNREACHABLE: &str = "build-secrets";

/// [`CONFIG`] whose `hello` builds with a source the settings do not grant
/// (`elsewhere`), one they do that does not exist (`absent-pkg`) and
/// `builder-access-token`.
pub fn build_unreachable() -> String {
    let mapping = "pkg: elsewhere, gone: absent-pkg, token: builder-access-token";
    built_with(CONFIG, "hello", "pkg, gone, token", mapping)
}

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

impl super::Stand {
    /// The names of the Store's objects holding `needle` in their name or
    /// bytes.
    pub fn holding(&self, needle: &str) -> Vec<String> {
        let names = self.google.names("store").into_iter();
        let holds = |name: &String| {
            let (_, bytes) = self.google.object("store", name).unwrap();
            name.contains(needle) || String::from_utf8_lossy(&bytes).contains(needle)
        };
        names.filter(holds).collect()
    }
}
