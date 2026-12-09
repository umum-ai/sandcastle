use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use sandcastle::{
    gcp::{self, Execution, World},
    local::Local,
};
use sandcastle_core::{
    clock::SystemClock,
    config::{Settings, parse_duration},
    faults::Faults,
    ops::{APPROVERS, Converge, approvers},
};
use sandcastle_gcp::{
    credentials::Credentials,
    executor::{REPOS_VAR, TOKEN_VAR},
    storage::{GcsStore, STORAGE},
};

/// The variable in which Cloud Run gives a job's execution its own name.
const EXECUTION: &str = "CLOUD_RUN_EXECUTION";
use sandcastle_local::{
    adapters::{DockerJobs, DockerRemnants, HttpProber, LocalExecutor, LocalState},
    fake_github::{App, Installation, Repos, Stand, router_with_stand},
    process::identity,
    secrets::{app_key, secret},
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
        /// The instance settings file; the config is the control
        /// repository's file they name (PRD §12).
        #[arg(long)]
        settings: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8080")]
        listen: SocketAddr,
    },
    /// Run one reconciler pass against the instance settings and the
    /// approved config, and exit: read the control repository's config
    /// (pending when it differs from the approved one), resume
    /// the commands received and not admitted, start an execution for every
    /// staging whose latest seq converges without a live one, queue the
    /// expired ones' destroy, sweep what has been unreferenced for more than
    /// twice `limits.ttl`. The executions it starts outlive it. As `serve`,
    /// it acts on GitHub as the App and does not start without its id and
    /// key. Its first line names the pass and its process.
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
    /// Run the root run of a PR's approval (started by a pass): plan its
    /// roots on its merge commit with the token of `SANDCASTLE_GITHUB_TOKEN`
    /// alone, save the plan set, and exit.
    RootRun {
        #[arg(long)]
        settings: PathBuf,
        /// The approval id.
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

/// What `fake-github` is given.
#[derive(Args)]
struct FakeGithubArgs {
    /// A directory of repositories; repeated, each holds others.
    #[arg(long, required = true)]
    repos: Vec<PathBuf>,
    #[arg(long)]
    listen: SocketAddr,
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
        } => return sandcastle::local::root_run::run(&settings, &run, launch).await,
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

/// `reconcile`: one pass, its process first, its lines printed.
async fn reconcile(settings: &Path) -> anyhow::Result<()> {
    let ops = sandcastle::serve::start(settings)?.reconciler()?;
    println!("{}", sandcastle::serve::header(&ops));
    // A reclamation's lines are printed as they happen.
    let ops = ops.saying(Arc::new(|line| println!("{line}")));
    // the lines first, also of a pass the Store failed: then a non-zero
    // exit, which the reconcile job retries
    let (lines, failed) = match sandcastle_server::pass(&ops).await {
        Ok(lines) => (lines, None),
        Err(f) => (f.lines, Some(f.error)),
    };
    for line in lines {
        println!("{line}");
    }
    failed.map_or(Ok(()), |e| {
        Err(anyhow::anyhow!("the pass could not do its work: {e}"))
    })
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

/// The content of the secret file `file`, which must exist.
fn read_secret(file: &Path) -> anyhow::Result<String> {
    let data = file.parent().context("a secret file in a directory")?;
    let name = file.file_name().context("a secret file")?;
    secret(data, &name.to_string_lossy())?
        .with_context(|| format!("{} does not exist", file.display()))
}

/// `fake-github`: the router of a fake GitHub over the repositories in
/// `args`.
fn fake_github(args: FakeGithubArgs) -> anyhow::Result<axum::Router> {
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
    use super::*;

    /// The fake GitHub's arguments on Cloud Run, as `gcp_github_args` of
    /// scripts/stack-lib/gcp.sh gives them, are a `fake-github` in the
    /// stand's mode.
    #[test]
    fn the_google_cloud_stands_fake_github_arguments_parse() {
        let out = std::process::Command::new("bash")
            .args([
                "-c",
                "source scripts/stack-lib.sh && source scripts/stack-lib/gcp.sh && gcp_github_args https://serve.run.app sc-github-state-1",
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
