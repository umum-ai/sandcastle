//! The `sandcastle` binary: `serve`, `converge`, and the local pieces
//! `stack-up` and the tests start (`fake-github`, `published-host`).
//!
//! Data directory layout: `config.yaml` (PRD §12), `token` (the bearer token
//! `/mcp` accepts), `store/` (`journal/<name>`, `receipts/<request-id>`),
//! `state/` (tofu state), `work/` (checkouts and tofu working directories),
//! `run/` (pids of live executions), `logs/`,
//! `github/` (the fake GitHub's repositories), `serve.addr` and `github.addr`
//! (where each listens, written once it answers).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use sandcastle_core::config::Config;
use sandcastle_core::converge::Converge;
use sandcastle_github::GitHub;
use sandcastle_iac::Tofu;
use sandcastle_local::{BuildxBuilder, ChildExecutor, DockerInventory, FsStore, LocalState};

#[derive(Parser)]
#[command(
    version,
    about = "Throwaway stagings composed of chosen refs of several repositories"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Args, Clone)]
struct Instance {
    /// The instance's data directory.
    #[arg(long)]
    data_dir: PathBuf,
    /// The key of this instance; every resource it creates carries it.
    #[arg(long)]
    instance: String,
    /// Base URL of the GitHub REST API.
    #[arg(long)]
    github_url: String,
}

impl Instance {
    fn base_args(&self) -> Vec<String> {
        vec![
            "--data-dir".into(),
            self.data_dir.to_string_lossy().into_owned(),
            "--instance".into(),
            self.instance.clone(),
            "--github-url".into(),
            self.github_url.clone(),
        ]
    }

    fn config(&self) -> Result<Config> {
        Config::load(&self.data_dir.join("config.yaml"))
    }

    fn store(&self) -> FsStore {
        FsStore::new(self.data_dir.join("store"))
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve `/v1/health` and MCP at `/mcp` with the local adapter.
    Serve {
        #[command(flatten)]
        instance: Instance,
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: SocketAddr,
    },
    /// Run one converge execution for a staging, started for a seq (any
    /// newer desired seq is converged too).
    Converge {
        #[command(flatten)]
        instance: Instance,
        #[arg(long)]
        name: String,
        #[arg(long)]
        seq: u64,
    },
    /// Serve the fixture repositories in the shape of the GitHub REST API.
    FakeGithub {
        /// Directory of `<owner>/<repo>/<branch>/` fixtures.
        #[arg(long)]
        fixtures: PathBuf,
        #[arg(long)]
        data_dir: PathBuf,
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: SocketAddr,
    },
    /// Print the host at which ports published by the Docker daemon answer.
    PublishedHost {
        #[arg(long)]
        instance: String,
    },
}

/// Writes `serve.addr` / `github.addr` atomically.
fn write_addr(path: &Path, addr: SocketAddr) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, addr.to_string())?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Cmd::Serve { instance, listen } => {
            let token = std::fs::read_to_string(instance.data_dir.join("token"))
                .context("read the token file of the data directory")?
                .trim()
                .to_string();
            anyhow::ensure!(!token.is_empty(), "the token file is empty");
            let config = instance.config()?;
            let actor = config
                .allow
                .first()
                .cloned()
                .context("the config's `allow` names no account for the token")?;
            let app = Arc::new(sandcastle_server::App {
                store: Box::new(instance.store()),
                executor: Box::new(ChildExecutor {
                    exe: std::env::current_exe()?,
                    base_args: instance.base_args(),
                    run: instance.data_dir.join("run"),
                    logs: instance.data_dir.join("logs"),
                }),
                config,
                token,
                actor,
                github_url: instance.github_url.clone(),
            });
            let listener = tokio::net::TcpListener::bind(listen).await?;
            write_addr(
                &instance.data_dir.join("serve.addr"),
                listener.local_addr()?,
            )?;
            sandcastle_server::serve(listener, app).await?;
        }
        Cmd::Converge {
            instance,
            name,
            seq,
        } => {
            tokio::task::spawn_blocking(move || converge(&instance, &name, seq)).await??;
        }
        Cmd::FakeGithub {
            fixtures,
            data_dir,
            listen,
        } => {
            let listener = tokio::net::TcpListener::bind(listen).await?;
            let addr = listener.local_addr()?;
            let ready = data_dir.join("github.addr");
            sandcastle_github::fake::serve(&fixtures, &data_dir.join("github"), listener, || {
                write_addr(&ready, addr)
            })
            .await?;
        }
        Cmd::PublishedHost { instance } => {
            let host =
                tokio::task::spawn_blocking(move || sandcastle_local::published_host(&instance))
                    .await??;
            println!("{host}");
        }
    }
    Ok(())
}

fn converge(instance: &Instance, name: &str, seq: u64) -> Result<()> {
    eprintln!("converge {name}: started for seq {seq}");
    let config = instance.config()?;
    Converge {
        store: &instance.store(),
        builder: &BuildxBuilder::from_env(),
        state: &LocalState {
            root: instance.data_dir.join("state"),
        },
        inventory: &DockerInventory {
            instance: instance.instance.clone(),
        },
        config: &config,
        github: &GitHub::new(&instance.github_url),
        tofu: &Tofu::from_env()?,
        work: instance.data_dir.join("work"),
    }
    .run(name)
}
