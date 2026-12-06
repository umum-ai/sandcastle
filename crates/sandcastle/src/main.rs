use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use clap::{Parser, Subcommand};
use sandcastle_core::{
    binaries::{self, Binaries},
    clock::SystemClock,
    config::Settings,
    faults::Faults,
    ops::{APPROVERS, Converge, Ops, Providers, approvers},
    process::Launcher,
    providers::GitHub,
    store::Store,
};
use sandcastle_github::{Bot, HttpDocuments, HttpGitHub};
use sandcastle_iac::Tofu;
use sandcastle_local::{
    adapters::{
        Buildx, DockerImages, DockerJobs, DockerRemnants, HttpFetch, HttpProber, LocalExecutor,
        LocalState, on_path,
    },
    gate::RegistryGate,
    process::{SystemLauncher, identity},
    registry::OciRegistry,
    secrets::{
        GITHUB_APP_SECRET, GITHUB_BOT_TOKEN, GITHUB_WEBHOOK_SECRET, LINK_PASSWORD, secret,
        signing_key,
    },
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
    #[command(flatten)]
    Client(sandcastle::cli::Command),
    /// Serve `/v1/health`, REST under `/v1`, the MCP server at `/mcp`, the
    /// token endpoint at `/oauth/token`, the browser flow at `/authorize` and
    /// GitHub's webhooks at `/github/webhook`, reached at the settings' `public_url`, on the approved config
    /// (`config/current` of the Store, read at each use: an approval applies
    /// without a restart; with none, staging operations are refused) and
    /// reading the control repository's config at each reconciler pass, the
    /// first at its start (the GitHub App's client secret, the webhook
    /// secret, the bot's token and the optional link password are read from
    /// the data directory's secret area; the approvers from SANDCASTLE_APPROVERS, GitHub logins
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
    /// twice `limits.ttl`. The executions it starts outlive it.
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
    /// secret and the file of the bot's token (read at the start).
    #[command(hide = true)]
    FakeGithub {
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
        #[arg(long, requires_all = ["webhook_secret_file", "bot_token_file"])]
        webhook_url: Option<String>,
        #[arg(long, requires = "webhook_url")]
        webhook_secret_file: Option<PathBuf>,
        #[arg(long, requires = "webhook_url")]
        bot_token_file: Option<PathBuf>,
        /// A file of default branches, `<owner>/<repo> <branch>` per line,
        /// read at every request (else every default branch is `main`).
        #[arg(long)]
        default_branches: Option<PathBuf>,
    },
}

/// The parts of the local adapter `serve` and `converge` share.
struct Local {
    settings: Arc<Settings>,
    data: PathBuf,
    store: Arc<dyn Store>,
    github: Arc<dyn GitHub>,
    launcher: Arc<dyn Launcher>,
}

impl Local {
    /// The instance settings of `path`. The config is not read here: every
    /// use reads the approved one, `config/current` of the Store, and each
    /// reconciler pass reads the control repository's file.
    fn load(path: &Path) -> anyhow::Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        // refused, naming the file, before anything of the data directory is opened
        let named = || format!("the instance settings {}", path.display());
        let settings = Settings::from_yaml(&text).with_context(named)?;
        let data = PathBuf::from(&settings.local().with_context(named)?.data);
        let github: Arc<dyn GitHub> = Arc::new(HttpGitHub::new(&settings.github.url));
        Ok(Self {
            store: Arc::new(FsStore::open(&data.join("store"))?),
            github,
            launcher: Arc::new(SystemLauncher),
            settings: Arc::new(settings),
            data,
        })
    }

    /// The Ops of `serve` and `sandcastle reconcile`: executions are this
    /// binary's `converge` on the same settings.
    fn ops(self, settings: PathBuf) -> anyhow::Result<Ops> {
        let executor = LocalExecutor {
            launcher: self.launcher.clone(),
            exe: std::env::current_exe().context("the path of this binary")?,
            settings,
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
            Providers {
                settings: self.settings,
                store: self.store,
                github: self.github,
                executor: Arc::new(executor),
                images: Arc::new(images),
                builder: Arc::new(builder),
                registry: Arc::new(registry),
                state: Arc::new(LocalState {
                    state_dir: self.data.join("state"),
                }),
                clock: Arc::new(SystemClock),
            },
            identity(std::process::id())?,
        ))
    }

    /// The local `Registry`, with the gate of `cloud.local.registry_container`
    /// when the settings name one.
    fn oci_registry(&self) -> OciRegistry {
        let mut registry = OciRegistry::new(self.registry(), &self.instance());
        let local = self.settings.cloud.local.as_ref();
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

    /// `cloud.local.registry`, if the settings name one.
    fn registry(&self) -> Option<String> {
        let local = self.settings.cloud.local.as_ref();
        local.and_then(|l| l.registry.clone())
    }

    fn instance(&self) -> String {
        self.settings
            .cloud
            .local
            .as_ref()
            .map(|l| l.instance.clone())
            .unwrap_or_default()
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (router, listen) = match Cli::parse().command {
        Command::Client(command) => {
            let code = sandcastle::cli::execute(command, sandcastle::cli::Context::process()).await;
            std::process::exit(code);
        }
        Command::Serve { settings, listen } => {
            let settings = std::path::absolute(&settings)?;
            let mut local = Local::load(&settings)?;
            let key = signing_key(&local.data)?;
            // Read once here; an unreadable, shared or empty file stops the start.
            let link_password = secret(&local.data, LINK_PASSWORD)?;
            let webhook_secret = secret(&local.data, GITHUB_WEBHOOK_SECRET)?;
            // The bot's token: commands by comment read permissions and
            // write replies with it; without one every command is answered 502.
            let bot_token = secret(&local.data, GITHUB_BOT_TOKEN)?;
            let github = &local.settings.github;
            let local_github_url = github.url.clone();
            let bot_login = github.bot.clone();
            if let (Some(client_id), Some(app_secret)) =
                (&github.client_id, secret(&local.data, GITHUB_APP_SECRET)?)
            {
                let web = github.web.as_deref().unwrap_or(&github.url);
                let http = HttpGitHub::new(&github.url).with_app(web, client_id, &app_secret);
                local.github = Arc::new(http);
            }
            let documents = Arc::new(HttpDocuments::default());
            let approvers = match std::env::var(APPROVERS) {
                Err(std::env::VarError::NotPresent) => Vec::new(),
                v => approvers(&v.with_context(|| format!("reading {APPROVERS}"))?),
            };
            let ops = local.ops(settings)?.with_documents(documents);
            let mut ops = ops.with_approvers(approvers);
            if let Some(token) = bot_token {
                let github = HttpGitHub::new(&local_github_url);
                let login = bot_login
                    .with_context(|| format!("{GITHUB_BOT_TOKEN} is there, github.bot is not"))?;
                ops = ops.with_comments(Arc::new(Bot {
                    github,
                    token,
                    login,
                }));
            }
            let ops = Arc::new(ops);
            tokio::spawn({
                let ops = ops.clone();
                async move { ops.background().await }
            });
            (
                sandcastle_server::router(
                    ops,
                    &key,
                    link_password.as_deref(),
                    webhook_secret.as_deref(),
                ),
                listen,
            )
        }
        Command::Reconcile { settings } => {
            let settings = std::path::absolute(&settings)?;
            let ops = Local::load(&settings)?.ops(settings)?;
            // A reclamation's lines are printed as they happen.
            let ops = ops.saying(Arc::new(|line| println!("{line}")));
            for line in sandcastle_server::reconcile(&ops).await {
                println!("{line}");
            }
            return Ok(());
        }
        Command::Converge {
            settings,
            name,
            seq,
            launch: _,
        } => {
            let settings = std::path::absolute(&settings)?;
            let local = Local::load(&settings)?;
            let executor = LocalExecutor {
                launcher: local.launcher.clone(),
                exe: std::env::current_exe().context("the path of this binary")?,
                settings: settings.clone(),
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
            let result = converge.run(&name, seq).await?;
            eprintln!("{name} seq {seq}: {:?} {:?}", result.status, result.error);
            return Ok(());
        }
        Command::FakeGithub {
            repos,
            listen,
            client_id,
            client_secret_file,
            webhook_url,
            webhook_secret_file,
            bot_token_file,
            default_branches,
        } => {
            use sandcastle_local::fake_github::{App, Installation, Repos, router_with_app};
            let read = |file: &Path| -> anyhow::Result<String> {
                let data = file.parent().context("a secret file in a directory")?;
                let name = file.file_name().context("a secret file")?;
                secret(data, &name.to_string_lossy())?
                    .with_context(|| format!("{} does not exist", file.display()))
            };
            let mut dirs = repos.iter();
            let first = dirs.next().context("a directory of repositories")?;
            let mut repos = Repos::load(first)?;
            for dir in dirs {
                repos = repos.with(Repos::load(dir)?)?;
            }
            if let Some(file) = default_branches {
                repos = repos.with_default_branches(file);
            }
            let app = match (client_id, client_secret_file) {
                (Some(client_id), Some(file)) => Some(App {
                    client_id,
                    client_secret: read(&file)?,
                }),
                _ => None,
            };
            let installation = match (webhook_url, webhook_secret_file, bot_token_file) {
                (Some(webhook_url), Some(secret), Some(token)) => Some(Installation {
                    webhook_url,
                    webhook_secret: read(&secret)?,
                    token: read(&token)?,
                }),
                _ => None,
            };
            (router_with_app(repos, app, installation), listen)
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
