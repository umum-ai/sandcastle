use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use clap::{Parser, Subcommand};
use sandcastle::{
    gcp::{self, Execution, World},
    local::{
        Local,
        root_run::{self as local_run, Own},
    },
};
use sandcastle_core::{
    clock::SystemClock,
    config::Settings,
    faults::Faults,
    ops::{APPROVERS, Converge, approvers},
    roots::Run,
};
use sandcastle_gcp::executor::{REPOS_VAR, TOKEN_VAR, TOKENS_VAR};

use crate::fake_github::{FakeGithubArgs, fake_github};

mod fake_github;
#[cfg(test)]
#[path = "../tests/it/guides/text.rs"]
mod guides;
#[cfg(test)]
mod tests;

/// The variable in which Cloud Run gives a job's execution its own name.
const EXECUTION: &str = "CLOUD_RUN_EXECUTION";
use sandcastle_local::{
    adapters::{DockerJobs, DockerRemnants, HttpProber, LocalExecutor, LocalState},
    process::identity,
    secrets::app_key,
};

#[derive(Parser)]
#[command(name = "sandcastle", version, about = "Throwaway staging environments")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    Client(sandcastle::cli::Command),
    /// Serve `/v1/health`, REST under `/v1`, the MCP server at `/mcp`, the
    /// token endpoint at `/oauth/token`, the browser flow at `/authorize` and
    /// GitHub's webhooks at `/github/webhook`, reached at the settings' `public_url`, on the approved config
    /// (`config/current` of the Store, read at each use: an approval applies
    /// without a restart; with none, staging operations are refused) and
    /// reading the control repository's config at each reconciler pass, the
    /// first at its start (the GitHub App's id, private key and client
    /// secret, the webhook secret and the optional link password are read
    /// from the data directory's secret area, and it does not start without
    /// the App's id and key; the approvers from `SANDCASTLE_APPROVERS`, GitHub logins
    /// separated by commas or spaces); resume the commands
    /// received and not admitted at its start, and again with the expiry
    /// check every `limits.expiry_interval` (local adapter; on gcp the
    /// scheduled `reconcile` does that, and `serve` runs no pass).
    Serve {
        /// The local instance settings file. Its control.repo and
        /// control.path locate the project config on GitHub.
        #[arg(long)]
        settings: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: SocketAddr,
    },
    /// Run one reconciler pass against the instance settings and the
    /// approved config, and exit (on gcp, run another while one is due at
    /// once, for 90 seconds at most): read the control repository's config
    /// (pending when it differs from the approved one), resume
    /// the commands received and not admitted, start an execution for every
    /// staging whose latest seq converges without a live one, queue the
    /// expired ones' destroy, sweep what has been unreferenced for more than
    /// twice `limits.ttl`. The executions it starts outlive it. As `serve`,
    /// it acts on GitHub as the App and does not start without its id and
    /// key. Its first line names its process.
    Reconcile {
        #[arg(long)]
        settings: PathBuf,
    },
    /// Run the removals a reconciler pass found owed, as an execution of the
    /// converge job (gcp; started by a pass): print each, and exit.
    Remove {
        #[arg(long)]
        settings: PathBuf,
        /// The key it was launched with, as `converge`'s.
        #[arg(long)]
        launch: String,
    },
    /// Import a container (local) or Cloud Run service (gcp) outside a
    /// staging's state at the address given, from the staging's recorded
    /// bundle (the `import` a seq needing attention names): the bundle and
    /// its assets written under `./sandcastle-import`, its binary taken,
    /// each env secret read again, then `init` and `import` with its inputs
    /// and environment, on the staging's state (gcp: its backend, Google's
    /// APIs and `tofu` using the credentials of the environment,
    /// `GOOGLE_OAUTH_ACCESS_TOKEN`).
    Import {
        #[arg(long)]
        settings: PathBuf,
        /// The staging.
        #[arg(long)]
        name: String,
        /// The digest of the bundle, as the command names it.
        #[arg(long)]
        bundle: String,
        /// The stack's resource address of the service.
        address: String,
        /// The container's id, or the service's full resource name.
        id: String,
    },
    /// Run one staging's execution: build, apply, migrate, probe (started by
    /// `serve`).
    Converge {
        #[arg(long)]
        settings: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        seq: u64,
        /// The key it was launched with: a reconciler finds it by its argv
        /// when its launcher died before recording it.
        #[arg(long)]
        launch: String,
    },
    /// Run the root run of a plan set (started by a pass): plan its roots
    /// on its merge commit with the token of `SANDCASTLE_GITHUB_TOKEN`
    /// alone, save the plan set, and exit.
    RootRun {
        #[arg(long)]
        settings: PathBuf,
        /// The plan set's id.
        #[arg(long)]
        run: String,
        /// The key it was launched with, as `converge`'s.
        #[arg(long)]
        launch: String,
    },
    /// Run the apply run of a plan set an approver applied (started by a
    /// pass): apply its saved plans on its merge commit with the token of
    /// `SANDCASTLE_GITHUB_TOKEN` alone, and exit.
    RootApply {
        #[arg(long)]
        settings: PathBuf,
        /// The plan set's id.
        #[arg(long)]
        run: String,
        /// The key it was launched with, as `converge`'s.
        #[arg(long)]
        launch: String,
    },
    /// Run a drift plan (started by a pass): plan every root of its record
    /// on its repository's commit with that repository's token of
    /// `SANDCASTLE_GITHUB_TOKENS`, saving no plan, and exit.
    DriftRun {
        #[arg(long)]
        settings: PathBuf,
        /// The drift run's id.
        #[arg(long)]
        run: String,
        /// The key it was launched with, as `converge`'s.
        #[arg(long)]
        launch: String,
    },
    /// Serve a fake GitHub from `<repos>/<owner>/<repo>/<branch>/` (local stack
    /// only), with the user authorization of a GitHub App when given its
    /// client id and the file of its client secret (read at the start), and
    /// its installation when given the webhook URL, the file of the webhook
    /// secret, the App's id and the file of its public key (read at the
    /// start).
    #[command(hide = true)]
    FakeGithub(Box<FakeGithubArgs>),
    /// Make the GitHub App's private key in the secret area `data` once
    /// (local stack only; kept when it is there), and print its public key.
    #[command(hide = true)]
    AppKey {
        #[arg(long)]
        data: PathBuf,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (router, listen) = match Cli::parse().command {
        Command::Client(command) => {
            let code = sandcastle::cli::execute(command, sandcastle::cli::Context::process()).await;
            std::process::exit(code);
        }
        Command::Serve { settings, listen } => (serve(&settings)?, listen),
        Command::Reconcile { settings } => return reconcile(&settings).await,
        Command::Remove {
            settings,
            launch: _,
        } => return remove(&settings).await,
        Command::Import {
            settings,
            name,
            bundle,
            address,
            id,
        } => {
            let settings = std::path::absolute(settings)?;
            let dir = std::env::current_dir()?.join("sandcastle-import");
            let output = if is_gcp(&settings) {
                let world = World::google(&settings)?;
                let settings = gcp::read(&settings)?;
                gcp::import(settings, &world, &name, &bundle, &address, &id, &dir).await?
            } else {
                let import = Local::load(&settings)?.import(&settings)?;
                import.run(&name, &bundle, &address, &id, &dir).await?
            };
            print!("{output}");
            return Ok(());
        }
        Command::Converge {
            settings,
            name,
            seq,
            launch,
        } => return converge(&settings, &name, seq, launch).await,
        Command::RootRun {
            settings,
            run,
            launch,
        } => return plan(&settings, &run, launch).await,
        Command::RootApply {
            settings,
            run,
            launch,
        } => return apply(&settings, &run, launch).await,
        Command::DriftRun {
            settings,
            run,
            launch,
        } => return drift(&settings, &run, launch).await,
        Command::FakeGithub(args) => {
            let listen = args.listen;
            (fake_github(*args)?, listen)
        }
        Command::AppKey { data } => {
            print!("{}", app_key(&data)?);
            return Ok(());
        }
    };
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding {listen}"))?;
    let addr = listener.local_addr()?;
    // stack-up binds port 0 and reads the port the system chose from this line.
    eprintln!("listening on {addr}");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

/// `serve`: the router over the instance `settings` names, with the
/// background loop of its Ops started where it is the reconciler.
fn serve(settings: &Path) -> anyhow::Result<axum::Router> {
    let approvers = match std::env::var(APPROVERS) {
        Err(std::env::VarError::NotPresent) => Vec::new(),
        v => approvers(&v.with_context(|| format!("reading {APPROVERS}"))?),
    };
    sandcastle::serve::serving(sandcastle::serve::start(settings)?, approvers)
}

/// `reconcile`: its passes, their process first, their lines printed.
async fn reconcile(settings: &Path) -> anyhow::Result<()> {
    let ops = sandcastle::serve::start(settings)?.reconciler()?;
    println!("{}", sandcastle::serve::header(&ops));
    let ops = ops.saying(Arc::new(|line| println!("{line}")));
    // the lines first, also of a pass the Store failed: then a non-zero
    // exit, which the reconcile job retries
    let passed = sandcastle_server::passes(&ops).await;
    passed.map_err(|e| anyhow::anyhow!("the pass could not do its work: {e}"))
}

/// `remove`: the remover execution on gcp, each removal printed.
async fn remove(settings: &Path) -> anyhow::Result<()> {
    let settings = std::path::absolute(settings)?;
    let world = World::google(&settings)?;
    let lines = gcp::remove(gcp::read(&settings)?, &world, execution_id()?).await?;
    if lines.is_empty() {
        println!("nothing to remove");
    }
    for line in lines {
        println!("{line}");
    }
    Ok(())
}

/// The name Cloud Run gives this execution of a job.
fn execution_id() -> anyhow::Result<String> {
    std::env::var(EXECUTION)
        .ok()
        .filter(|v| !v.is_empty())
        .with_context(|| format!("{EXECUTION} is not set: this runs as a Cloud Run job execution"))
}

/// `converge`: the execution of the staging `name` at `seq`.
async fn converge(settings: &Path, name: &str, seq: u64, launch: String) -> anyhow::Result<()> {
    let settings = std::path::absolute(settings)?;
    if is_gcp(&settings) {
        return converge_gcp(&settings, name, seq, launch).await;
    }
    let local = Local::load(&settings)?;
    let (builder, iac, binaries) = (local.buildx(), local.tofu(&settings), local.binaries()?);
    let executor = LocalExecutor {
        launcher: local.launcher.clone(),
        exe: std::env::current_exe().context("the path of this binary")?,
        settings,
        logs: local.data.join("logs"),
    };
    let instance = local.instance();
    let converge = Converge {
        secrets: local.env_secrets(),
        states: local.states(),
        registry: Arc::new(local.oci_registry()),
        builder: Arc::new(builder),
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
        iac: Arc::new(iac),
        binaries: Arc::new(binaries),
        prober: Arc::new(HttpProber::new()?),
        clock: Arc::new(SystemClock),
        work: local.data.join("work"),
        execution: identity(std::process::id())?,
        launch,
        // docker's report of a container's end is its proof of death
        renews: false,
        executor: Arc::new(executor),
        state: Arc::new(LocalState {
            state_dir: local.data.join("state"),
        }),
        faults: Faults::default(),
        settings: local.settings,
        store: local.store,
        github: local.github,
    };
    let result = converge.run(name, seq).await?;
    eprintln!("{name} seq {seq}: {:?} {:?}", result.status, result.error);
    Ok(())
}

/// Whether the instance settings at `settings` are of the `gcp` adapter
/// (unreadable ones are not: the local adapter's load names why).
fn is_gcp(settings: &Path) -> bool {
    let text = std::fs::read_to_string(settings).unwrap_or_default();
    Settings::from_yaml(&text).is_ok_and(|s| s.cloud.adapter == "gcp")
}

/// `converge` as an execution of the converge job: its name and GitHub
/// access from the environment Cloud Run gives it.
async fn converge_gcp(settings: &Path, name: &str, seq: u64, launch: String) -> anyhow::Result<()> {
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let execution = Execution {
        id: execution_id()?,
        token: var(TOKEN_VAR),
        repos: var(REPOS_VAR)
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        launch,
    };
    let world = World::google(settings)?;
    let result = gcp::converge(gcp::read(settings)?, &world, execution, name, seq).await?;
    eprintln!("{name} seq {seq}: {:?} {:?}", result.status, result.error);
    Ok(())
}

/// On gcp, launches the pass that follows this execution of the run `id` of
/// the roots; a failure is a line on stderr, never the run's.
async fn ended(settings: &Path, run: Run, id: &str) {
    let launched = async {
        let settings = std::path::absolute(settings)?;
        if is_gcp(&settings) {
            let (world, me) = (World::google(&settings)?, execution_id()?);
            gcp::after_run(&gcp::read(&settings)?, &world, run, id, &me).await?;
        }
        anyhow::Ok(())
    };
    if let Err(e) = launched.await {
        eprintln!("launching a pass after the run {id}: {e:#}");
    }
}

/// The instance settings of a run of a plan set's roots, absolute, and its
/// environment's token, its one access to GitHub.
fn root_access(settings: &Path) -> anyhow::Result<(PathBuf, String)> {
    let settings = std::path::absolute(settings)?;
    let token =
        std::env::var(TOKEN_VAR).context("the root run's token is not in its environment")?;
    Ok((settings, token))
}

/// `root-run`: the root run of the plan set `run`.
async fn plan(settings: &Path, run: &str, launch: String) -> anyhow::Result<()> {
    let (settings, token) = root_access(settings)?;
    let ran = if is_gcp(&settings) {
        let (world, me) = (World::google(&settings)?, (execution_id()?, launch));
        gcp::root_plan(gcp::read(&settings)?, &world, me, run, token).await
    } else {
        let own = Own::open(&settings)?;
        local_run::root_plan(&settings, &own, run, launch, &token).await
    };
    ended(&settings, Run::Plan, run).await;
    match ran? {
        Some(_) => eprintln!("root run of the plan set {run}: saved"),
        None => eprintln!("root run of the plan set {run}: its lease is not this start's"),
    }
    Ok(())
}

/// `root-apply`: the apply run of the plan set `run`.
async fn apply(settings: &Path, run: &str, launch: String) -> anyhow::Result<()> {
    let (settings, token) = root_access(settings)?;
    let ran = if is_gcp(&settings) {
        let (world, me) = (World::google(&settings)?, (execution_id()?, launch));
        gcp::root_apply(gcp::read(&settings)?, &world, me, run, token).await
    } else {
        let own = Own::open(&settings)?;
        local_run::root_apply(&settings, &own, run, launch, &token).await
    };
    ended(&settings, Run::Apply, run).await;
    if ran? {
        eprintln!("apply run of the plan set {run}: ended");
    } else {
        eprintln!("apply run of the plan set {run}: its lease is not this start's");
    }
    Ok(())
}

/// `drift-run`: the drift run `run`, with a token per repository.
async fn drift(settings: &Path, run: &str, launch: String) -> anyhow::Result<()> {
    let settings = std::path::absolute(settings)?;
    let tokens =
        std::env::var(TOKENS_VAR).context("the drift run's tokens are not in its environment")?;
    let tokens = serde_json::from_str(&tokens).context("the drift run's tokens")?;
    let drift = if is_gcp(&settings) {
        let (world, me) = (World::google(&settings)?, (execution_id()?, launch));
        gcp::drift_run(&gcp::read(&settings)?, &world, me, tokens)?
    } else {
        local_run::drift_run(&settings, &Own::open(&settings)?, launch, tokens)?
    };
    let ran = drift.run(run).await;
    ended(&settings, Run::Drift, run).await;
    if ran? {
        eprintln!("drift plan {run}: ended");
    } else {
        eprintln!("drift plan {run}: its lease is not this start's");
    }
    Ok(())
}
