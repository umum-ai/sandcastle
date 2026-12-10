//! The command each stand prints to create a GitHub App
//! (`SANDCASTLE_CREATE_APP`, `SANDCASTLE_GCP_CREATE_APP`), copied and run as
//! a person does: what it gives the stand's binary, a double that prints its
//! arguments.

use std::{os::unix::fs::PermissionsExt, process::Command};

use super::{Stand, gcp::A, gcp_shims::Shims};

/// The instance the Google Cloud stand's command names.
pub const GCP_URL: &str = "https://sc-e4edd498-serve.run.app";
/// The credential that lets a browser into that stand's fake GitHub.
pub const CREDENTIAL: &str = "the-stands-credential";

/// The double of the binary.
const ARGS: &str = r#"printf '%s\n' "$@""#;

/// A stand's printed command.
pub struct Printed {
    /// The arguments it gives `sandcastle`.
    pub args: Vec<String>,
    /// The link that lets a browser into the fake GitHub, if the stand
    /// prints one.
    pub page: Option<String>,
    /// What holds the stand's directory, where its files go.
    _stand: Box<dyn std::any::Any + Send>,
}

/// The value of `key` in the lines `env`, copied from between its quotes.
fn copied<'a>(env: &'a str, key: &str) -> &'a str {
    let line = env.lines().find_map(|l| l.strip_prefix(&format!("{key}=")));
    let value = line.and_then(|v| v.strip_prefix('\'')?.strip_suffix('\''));
    value.unwrap_or_else(|| panic!("{key} in {env}"))
}

/// The arguments `command`, run from another directory in an environment
/// that holds nothing of the stand, gives its binary.
fn args(command: &str) -> Vec<String> {
    let mut bash = Command::new("/bin/bash");
    bash.args(["-c", command])
        .current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin");
    let out = bash.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines().map(str::to_owned).collect()
}

/// The local stand's, its fake GitHub at `github`, under a state directory
/// that needs quoting.
pub fn local(github: &str) -> Printed {
    let s = Stand::under(Some("with space"), 4242, github);
    s.bin(ARGS);
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    let key = "SANDCASTLE_CREATE_APP";
    let command = copied(&env, key);
    assert_eq!(super::evaluated(&s, key), command);
    Printed {
        args: args(command),
        page: None,
        _stand: Box::new(s),
    }
}

/// The Google Cloud stand's, its fake GitHub at `github`.
pub fn gcp(github: &str) -> Printed {
    let shims = Shims::new("ya29.t");
    let env = shims.lib(
        A,
        &format!(
            "source scripts/stack-lib/gcp-roots.sh; gcp_scripts {GCP_URL}
             gcp_env {GCP_URL} {github} {CREDENTIAL} gh-agent tok gh-approver tok conv store key state images job"
        ),
    );
    let bin = shims.stand("fixmate-r0", A).join("bin/sandcastle");
    std::fs::write(&bin, format!("#!/usr/bin/env bash\n{ARGS}\n")).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
    Printed {
        args: args(copied(&env, "SANDCASTLE_GCP_CREATE_APP")),
        page: Some(copied(&env, "SANDCASTLE_GCP_GITHUB_PAGE").to_owned()),
        _stand: Box::new(shims),
    }
}
