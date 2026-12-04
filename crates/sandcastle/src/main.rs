use std::{net::SocketAddr, path::PathBuf};

use anyhow::Context;
use clap::{Parser, Subcommand};
use sandcastle_core::config::Config;

#[derive(Parser)]
#[command(name = "sandcastle", version, about = "Throwaway staging environments")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve `/v1/health` and the MCP server at `/mcp`.
    Serve {
        /// The instance config file (PRD §12).
        #[arg(long)]
        config: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: SocketAddr,
    },
    /// Serve a fake GitHub from `<repos>/<owner>/<repo>/<branch>/` (local stack only).
    #[command(hide = true)]
    FakeGithub {
        #[arg(long)]
        repos: PathBuf,
        #[arg(long)]
        listen: SocketAddr,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (router, listen) = match Cli::parse().command {
        Command::Serve { config, listen } => {
            let text = std::fs::read_to_string(&config)
                .with_context(|| format!("reading {}", config.display()))?;
            let config = Config::from_yaml(&text).context("parsing the config")?;
            (sandcastle_server::router(config), listen)
        }
        Command::FakeGithub { repos, listen } => {
            let repos = sandcastle_local::fake_github::Repos::load(&repos)?;
            (sandcastle_local::fake_github::router(repos), listen)
        }
    };
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    // stack-up binds port 0 and reads the port the system chose from this line.
    eprintln!("listening on {}", listener.local_addr()?);
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
