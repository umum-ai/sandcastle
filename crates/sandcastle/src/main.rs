use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use clap::{Args, Parser, Subcommand};
use sandcastle::local::Local;
use sandcastle_core::{
    binaries::{self, Binaries},
    clock::SystemClock,
    config::parse_duration,
    faults::Faults,
    ops::{APPROVERS, Converge, approvers},
};
use sandcastle_github::HttpDocuments;
use sandcastle_iac::Tofu;
use sandcastle_local::{
    adapters::{
        Buildx, DockerJobs, DockerRemnants, HttpFetch, HttpProber, LocalExecutor, LocalState,
        on_path,
    },
    fake_github::{App, Installation, Repos, router_with_app},
    process::identity,
    secrets::{GITHUB_WEBHOOK_SECRET, LINK_PASSWORD, app_key, secret, signing_key},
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
    /// check every `limits.expiry_interval`.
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
    /// key.
    Reconcile {
        #[arg(long)]
        settings: PathBuf,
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
    /// Serve a fake GitHub from `<repos>/<owner>/<repo>/<branch>/` (local stack
    /// only), with the user authorization of a GitHub App when given its
    /// client id and the file of its client secret (read at the start), and
    /// its installation when given the webhook URL, the file of the webhook
    /// secret, the App's id and the file of its public key (read at the
    /// start).
    #[command(hide = true)]
    FakeGithub(FakeGithubArgs),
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
        Command::Converge {
            settings,
            name,
            seq,
            launch: _,
        } => return converge(&settings, &name, seq).await,
        Command::FakeGithub(args) => {
            let listen = args.listen;
            (fake_github(args)?, listen)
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
/// background loop of its Ops started.
fn serve(settings: &Path) -> anyhow::Result<axum::Router> {
    let settings = std::path::absolute(settings)?;
    let local = Local::load(&settings)?;
    let key = signing_key(&local.data)?;
    // Read once here; an unreadable, shared or empty file stops the start.
    let link_password = secret(&local.data, LINK_PASSWORD)?;
    let webhook_secret = secret(&local.data, GITHUB_WEBHOOK_SECRET)?;
    // The App's bot reads permissions and writes replies of commands by comment.
    let bot = Arc::new(local.bot()?);
    let documents = Arc::new(HttpDocuments::default());
    let approvers = match std::env::var(APPROVERS) {
        Err(std::env::VarError::NotPresent) => Vec::new(),
        v => approvers(&v.with_context(|| format!("reading {APPROVERS}"))?),
    };
    let ops = local.ops(settings)?.with_documents(documents);
    let ops = Arc::new(ops.with_approvers(approvers).with_comments(bot));
    tokio::spawn({
        let ops = ops.clone();
        async move { ops.background().await }
    });
    Ok(sandcastle_server::router(
        ops,
        &key,
        link_password.as_deref(),
        webhook_secret.as_deref(),
    ))
}

/// `reconcile`: one pass, its lines printed.
async fn reconcile(settings: &Path) -> anyhow::Result<()> {
    let settings = std::path::absolute(settings)?;
    let local = Local::load(&settings)?;
    let bot = Arc::new(local.bot()?);
    let ops = local.ops(settings)?.with_comments(bot);
    // A reclamation's lines are printed as they happen.
    let ops = ops.saying(Arc::new(|line| println!("{line}")));
    for line in sandcastle_server::reconcile(&ops).await {
        println!("{line}");
    }
    Ok(())
}

/// `converge`: the execution of the staging `name` at `seq`.
async fn converge(settings: &Path, name: &str, seq: u64) -> anyhow::Result<()> {
    let settings = std::path::absolute(settings)?;
    let local = Local::load(&settings)?;
    let executor = LocalExecutor {
        launcher: local.launcher.clone(),
        exe: std::env::current_exe().context("the path of this binary")?,
        settings,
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
        binaries: Arc::new(Binaries {
            dir: local.data.join("iac"),
            source: local.settings.iac_releases.clone(),
            terraform_source: local.settings.terraform_releases.clone(),
            platform: binaries::platform(),
            shipped: on_path("tofu"),
            fetch: Arc::new(HttpFetch::new()?),
            clock: Arc::new(SystemClock),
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
        settings: local.settings,
        store: local.store,
        github: local.github,
    };
    let result = converge.run(name, seq).await?;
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
    // Roadmap 46 builds this mode next; until then it refuses to start open.
    if args.stand_credential_file.is_some() {
        anyhow::bail!("fake-github: the stand's credential and its tokens are not built yet");
    }
    let mut dirs = args.repos.iter();
    let first = dirs.next().context("a directory of repositories")?;
    let mut repos = Repos::load(first)?;
    for dir in dirs {
        repos = repos.with(Repos::load(dir)?)?;
    }
    if let Some(file) = args.default_branches {
        repos = repos.with_default_branches(file);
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
    Ok(router_with_app(
        repos,
        app,
        installation,
        Arc::new(SystemClock),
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
                "source scripts/stack-lib.sh && source scripts/stack-lib/gcp.sh && gcp_github_args https://serve.run.app",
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
    }
}
