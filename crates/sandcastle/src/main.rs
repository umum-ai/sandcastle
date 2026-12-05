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
    faults::Faults,
    ops::{Converge, Ops},
    process::Launcher,
    providers::GitHub,
    store::Store,
};
use sandcastle_github::HttpGitHub;
use sandcastle_iac::Tofu;
use sandcastle_local::{
    adapters::{
        Buildx, DockerImages, DockerJobs, DockerRemnants, HttpProber, LocalExecutor, LocalState,
    },
    gate::RegistryGate,
    process::{SystemLauncher, identity},
    registry::OciRegistry,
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
    /// Run one reconciler pass against the instance config and exit: resume
    /// the commands received and not admitted, start an execution for every
    /// staging whose latest seq converges without a live one, queue the
    /// expired ones' destroy, sweep what has been unreferenced for more than
    /// twice `limits.ttl`. The executions it starts outlive it.
    Reconcile {
        #[arg(long)]
        config: PathBuf,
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
        /// The key it was launched with: a reconciler finds it by its argv
        /// when its launcher died before recording it.
        #[arg(long)]
        launch: String,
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

    /// The Ops of `serve` and `sandcastle reconcile`: executions are this
    /// binary's `converge` on the same config.
    fn ops(self, config: PathBuf) -> anyhow::Result<Ops> {
        let executor = LocalExecutor {
            launcher: self.launcher.clone(),
            exe: std::env::current_exe().context("the path of this binary")?,
            config,
            logs: self.data.join("logs"),
        };
        let images = DockerImages {
            launcher: self.launcher.clone(),
            binary: "docker".into(),
            instance: self.instance(),
        };
        let registry = self.oci_registry();
        let builder = Buildx {
            launcher: self.launcher.clone(),
            binary: "buildx".into(),
            docker: "docker".into(),
            instance: self.instance(),
        };
        Ok(Ops::new(
            self.config,
            self.store,
            self.github,
            Arc::new(executor),
            Arc::new(images),
            Arc::new(builder),
            Arc::new(registry),
            Arc::new(SystemClock),
            identity(std::process::id())?,
        ))
    }

    /// The local `Registry`, with the gate of `cloud.local.registry_container`
    /// when the config names one.
    fn oci_registry(&self) -> OciRegistry {
        let mut registry = OciRegistry::new(self.registry(), &self.instance());
        let local = self.config.cloud.local.as_ref();
        registry.gate = local
            .and_then(|l| l.registry_container.clone())
            .map(|container| RegistryGate {
                launcher: self.launcher.clone(),
                binary: "docker".into(),
                instance: self.instance(),
                container,
                clock: Arc::new(SystemClock),
            });
        registry
    }

    /// `cloud.local.registry`, if the config names one.
    fn registry(&self) -> Option<String> {
        let local = self.config.cloud.local.as_ref();
        local.and_then(|l| l.registry.clone())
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
            let ops = Arc::new(Local::load(&config)?.ops(config)?);
            tokio::spawn({
                let ops = ops.clone();
                async move { ops.background().await }
            });
            (
                Box::new(move |base| sandcastle_server::router(ops, base)),
                listen,
            )
        }
        Command::Reconcile { config } => {
            let config = std::path::absolute(&config)?;
            let ops = Local::load(&config)?.ops(config)?;
            // A reclamation's lines are printed as they happen.
            let ops = ops.saying(Arc::new(|line| println!("{line}")));
            for line in sandcastle_server::reconcile(&ops).await {
                println!("{line}");
            }
            return Ok(());
        }
        Command::Converge {
            config,
            name,
            seq,
            launch: _,
        } => {
            let config = std::path::absolute(&config)?;
            let local = Local::load(&config)?;
            let executor = LocalExecutor {
                launcher: local.launcher.clone(),
                exe: std::env::current_exe().context("the path of this binary")?,
                config: config.clone(),
                logs: local.data.join("logs"),
            };
            let instance = local.instance();
            let converge = Converge {
                registry: Arc::new(local.oci_registry()),
                builder: Arc::new(Buildx {
                    launcher: local.launcher.clone(),
                    binary: "buildx".into(),
                    docker: "docker".into(),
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
                    state_dir: local.data.join("state"),
                    plugin_cache: local.data.join("plugins"),
                }),
                prober: Arc::new(HttpProber::new()?),
                clock: Arc::new(SystemClock),
                work: local.data.join("work"),
                execution: identity(std::process::id())?,
                executor: Arc::new(executor),
                state: Arc::new(LocalState {
                    state_dir: local.data.join("state"),
                }),
                faults: Faults::default(),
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
