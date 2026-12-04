//! The `sandcastle` binary: `serve`, `converge`, `reconcile`, and the local
//! pieces `stack-up` and the tests start (`fake-github`, `fake-releases`,
//! `published-host`).
//!
//! Data directory layout: `config.yaml` (PRD §12), `token` (the bearer token
//! `/mcp` and `/v1/logs` accept), `store/` (`journal/<name>`,
//! `receipts/<request-id>`, `builds/<key>` (the build index),
//! `bundles/<name>/<digest>`, `events/<name>/<seq>` (a run's events),
//! `logs/<name>/<seq>-<log>` (a failed tool's whole output)),
//! `state/<name>/` (tofu state), `work/<name>/` (checkouts and tofu working
//! directories), `logs/` (converge logs, `build-<key>-<attempt>.log`),
//! `faults/` (armed kill points, debug builds only), `github/` (the fake GitHub's repositories),
//! `releases/` (the fake release server's synthetic releases), `release-source`
//! (the stand's release source: `public`, `fake`, `unreachable` or a URL),
//! `iac-releases` (the release source's base URL the latest `serve` started
//! with; every process of the instance reads it at use), `iac-cache/<version>/`
//! (verified OpenTofu releases: `tofu` and `tofu.sha256`, the SHA-256 of it
//! checked before each use; `.tmp-*` are downloads in flight or cut short,
//! never used),
//! `serve.addr`, `github.addr` and `releases.addr` (where each listens, written
//! once it answers), `registry.addr` (`host:port` of the stand's OCI registry,
//! rewritten by every `stack-up`; read at each use of the registry by
//! `LocalRegistry`), `work/<name>/assets/<svc>` (asset artifacts pulled for
//! apply), `work/<name>/export/<svc>` (an asset build's exported files).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use sandcastle_core::config::Config;
use sandcastle_core::converge::Converge;
use sandcastle_github::GitHub;
use sandcastle_iac::Tofu;
use sandcastle_local::{
    BuildxBuilder, ChildExecutor, DockerInventory, DockerJobs, FsStore, LocalRegistry, LocalState,
};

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
    /// Base URL of the OpenTofu releases (`<base>/v<version>/<file>`); one
    /// value per instance: `serve` keeps it in `<data-dir>/iac-releases`,
    /// which wins over this in every process (see `Instance::iac_releases`).
    #[arg(long, env = "SANDCASTLE_IAC_RELEASES", default_value = sandcastle_iac::PUBLIC_RELEASES)]
    iac_releases: String,
    /// Seconds after a failed expiry destroy before the reconciler queues it
    /// again (doubling with each failure, at most 6 hours); `serve` and
    /// `reconcile` read it alike.
    #[arg(long, env = "SANDCASTLE_EXPIRY_RETRY", default_value_t = 300,
          value_parser = clap::value_parser!(u64).range(1..))]
    expiry_retry: u64,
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
            "--iac-releases".into(),
            self.iac_releases.clone(),
        ]
    }

    /// The instance's release source now: the one its latest `serve` kept
    /// in `<data-dir>/iac-releases`, else this process's own. Read at each
    /// use, so a converge that outlives a restart of `serve` (carrying on to
    /// a newer seq) follows a switched source.
    fn iac_releases(&self) -> String {
        std::fs::read_to_string(self.data_dir.join("iac-releases"))
            .ok()
            .map(|kept| kept.trim().to_string())
            .filter(|kept| !kept.is_empty())
            .unwrap_or_else(|| self.iac_releases.clone())
    }

    fn config(&self) -> Result<Config> {
        Config::load(&self.data_dir.join("config.yaml"))
    }

    fn store(&self) -> FsStore {
        FsStore::new(self.data_dir.join("store"))
    }

    /// Starts converge executions as child processes of this binary.
    fn executor(&self) -> Result<ChildExecutor> {
        Ok(ChildExecutor {
            exe: std::env::current_exe()?,
            base_args: self.base_args(),
            data_dir: self.data_dir.clone(),
            logs: self.data_dir.join("logs"),
        })
    }

    /// The pieces a reconciler pass needs.
    fn app(&self, token: String) -> Result<sandcastle_server::App> {
        let config = self.config()?;
        let actor = config
            .allow
            .first()
            .cloned()
            .context("the config's `allow` names no account for the token")?;
        Ok(sandcastle_server::App {
            store: Box::new(self.store()),
            executor: Box::new(self.executor()?),
            config,
            token,
            actor,
            github_url: self.github_url.clone(),
            expiry_retry: Duration::from_secs(self.expiry_retry),
        })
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
        /// Seconds between reconciler passes; one also runs at start.
        #[arg(long, default_value_t = 300)]
        reconcile_every: u64,
    },
    /// Run one converge execution for a staging, started for a seq (any
    /// newer desired seq is converged too) as the execution its start
    /// reserved.
    Converge {
        #[command(flatten)]
        instance: Instance,
        #[arg(long)]
        name: String,
        #[arg(long)]
        seq: u64,
        #[arg(long)]
        execution: String,
    },
    /// Run one reconciler pass against a data directory: queue the destroy
    /// of every expired staging (once per expiry), resume stuck receipts,
    /// start an execution for every staging that needs one. Prints each
    /// expired staging it queued (`expired <name> at <expires_at>: queued
    /// destroy, receipt <id>`), what it started (`started <name> seq <seq>
    /// start <n>`) or `started nothing`.
    Reconcile {
        #[command(flatten)]
        instance: Instance,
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
    /// Serve OpenTofu releases from files, with synthetic ones written at
    /// start into `<data-dir>/releases`, and per-version request counts at
    /// `/counts`.
    FakeReleases {
        #[arg(long)]
        data_dir: PathBuf,
        /// More directories of `v<version>/<file>` (e.g. real release assets).
        #[arg(long)]
        releases: Vec<PathBuf>,
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: SocketAddr,
    },
    /// Print the host at which ports published by the Docker daemon answer.
    PublishedHost {
        #[arg(long)]
        instance: String,
    },
}

/// Writes `serve.addr`, `github.addr`, `iac-releases`… atomically.
fn write_addr(path: &Path, value: impl std::fmt::Display) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, value.to_string())?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Cmd::Serve {
            instance,
            listen,
            reconcile_every,
        } => {
            sandcastle_core::fault::init(&instance.data_dir, false);
            let token = std::fs::read_to_string(instance.data_dir.join("token"))
                .context("read the token file of the data directory")?
                .trim()
                .to_string();
            anyhow::ensure!(!token.is_empty(), "the token file is empty");
            let app = Arc::new(instance.app(token)?);
            // Only `serve` refuses a bad `iac`: passes and converges run with
            // it, so destroys go on; the up command applying it fails.
            app.config.iac().with_context(|| {
                format!("config {}", instance.data_dir.join("config.yaml").display())
            })?;
            write_addr(
                &instance.data_dir.join("iac-releases"),
                &instance.iac_releases,
            )?;
            let listener = tokio::net::TcpListener::bind(listen).await?;
            write_addr(
                &instance.data_dir.join("serve.addr"),
                listener.local_addr()?,
            )?;
            tokio::spawn(reconcile_ticks(
                app.clone(),
                Duration::from_secs(reconcile_every),
            ));
            sandcastle_server::serve(listener, app).await?;
        }
        Cmd::Converge {
            instance,
            name,
            seq,
            execution,
        } => {
            sandcastle_core::fault::init(&instance.data_dir, true);
            tokio::task::spawn_blocking(move || converge(&instance, &name, seq, &execution))
                .await??;
        }
        Cmd::Reconcile { instance } => {
            sandcastle_core::fault::init(&instance.data_dir, false);
            let report =
                tokio::task::spawn_blocking(move || instance.app(String::new())?.reconcile())
                    .await??;
            print!("{report}");
            anyhow::ensure!(report.errors.is_empty(), "the pass met errors");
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
        Cmd::FakeReleases {
            data_dir,
            releases,
            listen,
        } => {
            let listener = tokio::net::TcpListener::bind(listen).await?;
            let addr = listener.local_addr()?;
            let ready = data_dir.join("releases.addr");
            sandcastle_iac::fake::serve(&data_dir.join("releases"), &releases, listener, || {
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

/// A reconciler pass at once, then one every `every`, for as long as `serve` runs.
async fn reconcile_ticks(app: Arc<sandcastle_server::App>, every: Duration) {
    loop {
        let pass = app.clone();
        match tokio::task::spawn_blocking(move || pass.reconcile()).await {
            Ok(Ok(report)) if report.lines.is_empty() && report.errors.is_empty() => {}
            Ok(Ok(report)) => eprint!("reconcile: {report}"),
            Ok(Err(e)) => eprintln!("reconcile: {e:#}"),
            Err(e) => eprintln!("reconcile: {e}"),
        }
        tokio::time::sleep(every).await;
    }
}

fn converge(instance: &Instance, name: &str, seq: u64, execution: &str) -> Result<()> {
    eprintln!("converge {name}: execution {execution} started for seq {seq}");
    let config = instance.config()?;
    Converge {
        store: &instance.store(),
        executor: &instance.executor()?,
        builder: &BuildxBuilder::from_env(&instance.instance),
        state: &LocalState {
            root: instance.data_dir.join("state"),
        },
        inventory: &DockerInventory {
            instance: instance.instance.clone(),
        },
        config: &config,
        github: &GitHub::new(&instance.github_url),
        iac: &|| instance.config()?.iac(),
        iac_releases: &|| instance.iac_releases(),
        // Reads `<data-dir>/registry.addr` at each use, and only when an
        // asset artifact is pushed or pulled: an image-only run needs none.
        registry: &LocalRegistry {
            data_dir: instance.data_dir.clone(),
        },
        jobs: &DockerJobs {
            instance: instance.instance.clone(),
        },
        iac_cache: instance.data_dir.join("iac-cache"),
        tofu: &Tofu::from_env()?.on_spawn(sandcastle_core::fault::point),
        work: instance.data_dir.join("work"),
        logs: instance.data_dir.join("logs"),
    }
    .run(name, execution)
}
