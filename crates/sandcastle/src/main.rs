use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use clap::{Parser, Subcommand};
use sandcastle_core::{
    clock::SystemClock,
    config::Config,
    ops::{Converge, Ops},
    process::Launcher,
    providers::GitHub,
    store::Store,
};
use sandcastle_github::HttpGitHub;
use sandcastle_iac::Tofu;
use sandcastle_local::{
    adapters::{Buildx, DockerJobs, DockerRemnants, HttpProber, LocalExecutor},
    process::SystemLauncher,
    store::FsStore,
};

#[derive(Parser)]
#[command(name = "sandcastle", version, about = "Throwaway staging environments")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve `/v1/health` and the MCP server at `/mcp`; resume the commands
    /// received and not admitted at its start, and again with the expiry
    /// check every `limits.expiry_interval`.
    Serve {
        /// The instance config file (PRD §12).
        #[arg(long)]
        config: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: SocketAddr,
    },
    /// Run one staging's execution: build, apply, migrate, probe (started by
    /// `serve`).
    Converge {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        seq: u64,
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

/// The parts of the local adapter `serve` and `converge` share.
struct Local {
    config: Arc<Config>,
    data: PathBuf,
    store: Arc<dyn Store>,
    github: Arc<dyn GitHub>,
    launcher: Arc<dyn Launcher>,
}

impl Local {
    fn load(path: &Path) -> anyhow::Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let config = Config::from_yaml(&text).context("parsing the config")?;
        let local = config
            .cloud
            .local
            .clone()
            .context("the config has no cloud.local")?;
        let data = PathBuf::from(local.data);
        Ok(Self {
            store: Arc::new(FsStore::open(&data.join("store"))?),
            github: Arc::new(HttpGitHub::new(&config.github.url)),
            launcher: Arc::new(SystemLauncher),
            config: Arc::new(config),
            data,
        })
    }

    fn instance(&self) -> String {
        self.config
            .cloud
            .local
            .as_ref()
            .map(|l| l.instance.clone())
            .unwrap_or_default()
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The router is made once the listener is bound: serve's links name the
    // address it listens on.
    type MakeRouter = Box<dyn FnOnce(&str) -> axum::Router>;
    let (router, listen): (MakeRouter, SocketAddr) = match Cli::parse().command {
        Command::Serve { config, listen } => {
            let config = std::path::absolute(&config)?;
            let local = Local::load(&config)?;
            let executor = LocalExecutor {
                launcher: local.launcher.clone(),
                exe: std::env::current_exe().context("the path of this binary")?,
                config,
                logs: local.data.join("logs"),
            };
            let ops = Arc::new(Ops::new(
                local.config,
                local.store,
                local.github,
                Arc::new(executor),
                Arc::new(SystemClock),
            ));
            tokio::spawn({
                let ops = ops.clone();
                async move { ops.background().await }
            });
            (
                Box::new(move |base| sandcastle_server::router(ops, base)),
                listen,
            )
        }
        Command::Converge { config, name, seq } => {
            let local = Local::load(&config)?;
            let instance = local.instance();
            let iac = local
                .config
                .iac
                .as_ref()
                .map_or("tofu", |i| i.binary.as_str());
            let converge = Converge {
                builder: Arc::new(Buildx {
                    launcher: local.launcher.clone(),
                    binary: "buildx".into(),
                    instance: instance.clone(),
                }),
                jobs: Arc::new(DockerJobs {
                    launcher: local.launcher.clone(),
                    binary: "docker".into(),
                    instance: instance.clone(),
                }),
                remnants: Arc::new(DockerRemnants {
                    launcher: local.launcher.clone(),
                    binary: "docker".into(),
                    instance,
                }),
                iac: Arc::new(Tofu {
                    launcher: local.launcher.clone(),
                    binary: iac.into(),
                    state_dir: local.data.join("state"),
                    plugin_cache: local.data.join("plugins"),
                }),
                prober: Arc::new(HttpProber::new()?),
                clock: Arc::new(SystemClock),
                work: local.data.join("work"),
                config: local.config,
                store: local.store,
                github: local.github,
            };
            let result = converge.run(&name, seq).await?;
            eprintln!("{name} seq {seq}: {:?} {:?}", result.status, result.error);
            return Ok(());
        }
        Command::FakeGithub { repos, listen } => {
            let repos = sandcastle_local::fake_github::Repos::load(&repos)?;
            (
                Box::new(move |_: &str| sandcastle_local::fake_github::router(repos)),
                listen,
            )
        }
    };
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    let addr = listener.local_addr()?;
    // stack-up binds port 0 and reads the port the system chose from this line.
    eprintln!("listening on {addr}");
    axum::serve(listener, router(&format!("http://{addr}")))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
