//! `fake-github`: its arguments and the router they make.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use clap::Args;
use sandcastle_core::{clock::SystemClock, config::parse_duration};
use sandcastle_gcp::{
    credentials::Credentials,
    storage::{GcsStore, STORAGE},
};
use sandcastle_local::{
    fake_github::{App, Installation, Repos, Stand, router_with_stand},
    secrets::secret,
};

/// What `fake-github` is given.
#[derive(Args)]
pub struct FakeGithubArgs {
    /// A directory of repositories; repeated, each holds others.
    #[arg(long, required = true)]
    repos: Vec<PathBuf>,
    #[arg(long)]
    pub listen: SocketAddr,
    #[arg(long, requires = "client_secret_file")]
    client_id: Option<String>,
    #[arg(long, requires = "client_id")]
    client_secret_file: Option<PathBuf>,
    /// Where comments' `issue_comment` events are delivered (serve's
    /// `/github/webhook`).
    #[arg(long, requires_all = ["webhook_secret_file", "app_id", "app_public_key_file"])]
    webhook_url: Option<String>,
    #[arg(long, requires = "webhook_url")]
    webhook_secret_file: Option<PathBuf>,
    /// The App's id, the `iss` of its JWTs.
    #[arg(long, requires = "webhook_url")]
    app_id: Option<String>,
    /// The App's public key (`SubjectPublicKeyInfo` PEM) its JWTs are
    /// verified with.
    #[arg(long, requires = "webhook_url")]
    app_public_key_file: Option<PathBuf>,
    /// How long an installation token lives, as `90s`, `5m` or `1h`.
    #[arg(long, default_value = "1h", value_parser = parse_duration)]
    token_lifetime: std::time::Duration,
    /// A file of default branches, `<owner>/<repo> <branch>` per line,
    /// read at every request (else every default branch is `main`).
    #[arg(long)]
    default_branches: Option<PathBuf>,
    /// The Google Cloud stand's mode: a file of the stand's credential, the
    /// password of HTTP Basic (any user name) its `/_stand/` routes and its
    /// sign-in and comment forms then require.
    #[arg(long, requires = "tokens_file")]
    stand_credential_file: Option<PathBuf>,
    /// With the stand's credential: a file of the demo accounts' tokens,
    /// `<login> <token>` per line, in place of the fixed ones.
    #[arg(long, requires = "stand_credential_file")]
    tokens_file: Option<PathBuf>,
    /// A directory where the fake keeps what it records (comments, tokens,
    /// the delivery log…) across a restart: read before each change,
    /// written after it (else it lives in memory only).
    #[arg(long, conflicts_with = "state_bucket")]
    state_dir: Option<PathBuf>,
    /// The same in a Cloud Storage bucket, every write conditional on the
    /// generation read, with the credentials of the metadata server (the
    /// Google Cloud stand's, where instances overlap).
    #[arg(long)]
    state_bucket: Option<String>,
}

/// The content of the secret file `file`, which must exist.
fn read_secret(file: &Path) -> anyhow::Result<String> {
    let data = file.parent().context("a secret file in a directory")?;
    let name = file.file_name().context("a secret file")?;
    secret(data, &name.to_string_lossy())?
        .with_context(|| format!("{} does not exist", file.display()))
}

/// `fake-github`: the router of a fake GitHub over the repositories in
/// `args`.
pub fn fake_github(args: FakeGithubArgs) -> anyhow::Result<axum::Router> {
    let mut dirs = args.repos.iter();
    let first = dirs.next().context("a directory of repositories")?;
    let mut repos = Repos::load(first)?;
    for dir in dirs {
        repos = repos.with(Repos::load(dir)?)?;
    }
    if let Some(file) = args.default_branches {
        repos = repos.with_default_branches(file);
    }
    if let Some(dir) = args.state_dir {
        repos = repos.with_state_dir(&dir)?;
    }
    if let Some(bucket) = args.state_bucket {
        let credentials = Credentials::from_env(Arc::new(SystemClock))?;
        let store = GcsStore::new(STORAGE, &bucket, Arc::new(credentials));
        repos = repos.with_state(Arc::new(store));
    }
    let app = match (args.client_id, args.client_secret_file) {
        (Some(client_id), Some(file)) => Some(App {
            client_id,
            client_secret: read_secret(&file)?,
        }),
        _ => None,
    };
    let installation = match (
        args.webhook_url,
        args.webhook_secret_file,
        args.app_id,
        args.app_public_key_file,
    ) {
        (Some(webhook_url), Some(secret), Some(app_id), Some(public_key)) => Some(Installation {
            webhook_url,
            webhook_secret: read_secret(&secret)?,
            app_id,
            public_key: std::fs::read_to_string(&public_key)
                .with_context(|| format!("reading {}", public_key.display()))?,
            token_lifetime: args.token_lifetime,
        }),
        _ => None,
    };
    let stand = match (args.stand_credential_file, args.tokens_file) {
        (Some(credential), Some(tokens)) => Some(Stand::new(
            read_secret(&credential)?,
            &read_secret(&tokens)?,
        )?),
        _ => None,
    };
    Ok(router_with_stand(
        repos,
        app,
        installation,
        Arc::new(SystemClock),
        stand,
    ))
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;
    use crate::{Cli, Command};

    /// The fake GitHub's arguments on Cloud Run, as `gcp_github_args` of
    /// scripts/stack-lib/gcp.sh gives them, are a `fake-github` in the
    /// stand's mode.
    #[test]
    fn the_google_cloud_stands_fake_github_arguments_parse() {
        let out = std::process::Command::new("bash")
            .args([
                "-c",
                "set -euo pipefail; source scripts/stack-lib.sh && source scripts/stack-lib/gcp.sh && gcp_github_args https://serve.run.app sc-github-state-1",
            ])
            .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let args = String::from_utf8(out.stdout).unwrap();
        let cli = Cli::try_parse_from(std::iter::once("sandcastle").chain(args.lines())).unwrap();
        let Command::FakeGithub(args) = cli.command else {
            panic!("not fake-github: {args}");
        };
        assert_eq!(
            args.webhook_url.as_deref(),
            Some("https://serve.run.app/github/webhook")
        );
        assert_eq!(args.listen, "0.0.0.0:8080".parse().unwrap());
        let mounted = |file: Option<PathBuf>| file.unwrap().starts_with("/secrets");
        assert!(mounted(args.stand_credential_file) && mounted(args.tokens_file));
        assert!(mounted(args.client_secret_file) && mounted(args.webhook_secret_file));
        assert_eq!(args.state_bucket.as_deref(), Some("sc-github-state-1"));
    }
}
