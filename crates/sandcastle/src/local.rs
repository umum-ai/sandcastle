//! The parts of the local adapter that `serve`, `reconcile` and `converge`
//! share.
//!
//! The instance settings, the Store, the launcher, and GitHub as the
//! GitHub App, its id and private key read from the secret area (the local
//! adapter's arrangement: one identity, one secret area for all three).

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use sandcastle_core::{
    clock::SystemClock,
    config::Settings,
    ops::{Ops, Providers},
    process::Launcher,
    providers::{GitHub, NoSecrets, Secrets},
    store::Store,
};
use sandcastle_github::{Bot, HttpGitHub};
use sandcastle_local::{
    adapters::{Buildx, DockerImages, LocalExecutor, LocalState},
    env_file::EnvFile,
    gate::RegistryGate,
    process::{SystemLauncher, identity},
    registry::OciRegistry,
    secrets::{GITHUB_APP_SECRET, app_credentials, secret},
    store::FsStore,
};

/// GitHub as the App of `settings`, its id, private key and client secret
/// read from the secret area `secrets`.
///
/// # Errors
///
/// When the area lacks the App's id or key, or a secret cannot be read.
pub fn app_github(settings: &Settings, secrets: &Path) -> anyhow::Result<HttpGitHub> {
    let (app_id, key) = app_credentials(secrets)?;
    let github = &settings.github;
    let mut http =
        HttpGitHub::new(&github.url).with_app_key(&app_id, &key, Arc::new(SystemClock))?;
    if let (Some(client_id), Some(app_secret)) =
        (&github.client_id, secret(secrets, GITHUB_APP_SECRET)?)
    {
        let web = github.web.as_deref().unwrap_or(&github.url);
        http = http.with_app(web, client_id, &app_secret);
    }
    Ok(http)
}

pub struct Local {
    pub settings: Arc<Settings>,
    pub data: PathBuf,
    pub store: Arc<dyn Store>,
    /// GitHub, authenticated as the App: the one client of the process.
    pub http: Arc<HttpGitHub>,
    pub github: Arc<dyn GitHub>,
    pub launcher: Arc<dyn Launcher>,
}

impl Local {
    /// The instance settings of `path`, and GitHub as the App. The config is
    /// not read here: every use reads the approved one, `config/current` of
    /// the Store, and each reconciler pass reads the control repository's
    /// file.
    ///
    /// # Errors
    ///
    /// When the settings cannot be read or are invalid, or the secret area
    /// lacks the App's id (`github-app-id`) or key (`github-app-key`): the
    /// error names which.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        // refused, naming the file, before anything of the data directory is opened
        let named = || format!("the instance settings {}", path.display());
        let settings = Settings::from_yaml(&text).with_context(named)?;
        let data = PathBuf::from(&settings.local().with_context(named)?.data);
        let http = Arc::new(app_github(&settings, &data)?);
        Ok(Self {
            store: Arc::new(FsStore::open(&data.join("store"))?),
            github: http.clone(),
            http,
            launcher: Arc::new(SystemLauncher),
            settings: Arc::new(settings),
            data,
        })
    }

    /// The App's bot, writing with the process's GitHub client as the
    /// account the settings name in `github.bot`.
    ///
    /// # Errors
    ///
    /// When the settings name no `github.bot`.
    pub fn bot(&self) -> anyhow::Result<Bot> {
        let login = self.settings.github.bot.clone();
        let login = login.context("the instance settings name no github.bot, the App's bot")?;
        Ok(Bot {
            github: self.http.clone(),
            login,
        })
    }

    /// The Ops of `serve` and `sandcastle reconcile`: executions are this
    /// binary's `converge` on the same settings, and each reconciler pass
    /// redelivers the failed deliveries of the App's delivery log.
    ///
    /// # Errors
    ///
    /// When the path of this binary or the process's identity is unknown.
    pub fn ops(self, settings: PathBuf) -> anyhow::Result<Ops> {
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
        let hooks = self.http.clone();
        let secrets = self.env_secrets();
        let ops = Ops::new(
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
        );
        Ok(ops.with_hooks(hooks).with_secrets(secrets))
    }

    /// The instance's env secrets: its env file (`cloud.local.env_file`),
    /// else none.
    #[must_use]
    pub fn env_secrets(&self) -> Arc<dyn Secrets> {
        let local = self.settings.cloud.local.as_ref();
        match local.and_then(|l| l.env_file.as_ref()) {
            Some(path) => Arc::new(EnvFile { path: path.into() }),
            None => Arc::new(NoSecrets),
        }
    }

    /// The local `Registry`, with the gate of `cloud.local.registry_container`
    /// when the settings name one.
    #[must_use]
    pub fn oci_registry(&self) -> OciRegistry {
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

    #[must_use]
    pub fn instance(&self) -> String {
        self.settings
            .cloud
            .local
            .as_ref()
            .map(|l| l.instance.clone())
            .unwrap_or_default()
    }
}
