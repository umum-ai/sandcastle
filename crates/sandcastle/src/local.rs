//! The parts of the local adapter that `serve`, `reconcile` and `converge`
//! share.
//!
//! The instance settings, the Store, the launcher, and GitHub as the
//! GitHub App, its id and private key read from the secret area (the local
//! adapter's arrangement: one identity, one secret area for all three).

pub mod import;
pub mod root_run;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use sandcastle_core::{
    binaries::{self, Binaries},
    clock::SystemClock,
    config::Settings,
    ops::{Ops, Providers},
    process::Launcher,
    providers::{GitHub, NoSecrets, Secrets, SharedStates},
    store::Store,
};
use sandcastle_github::{Bot, HttpGitHub};
use sandcastle_iac::Tofu;
use sandcastle_local::{
    adapters::{Buildx, DockerImages, HttpFetch, LocalExecutor, LocalState, on_path},
    env_file::EnvFile,
    gate::RegistryGate,
    process::{SystemLauncher, identity},
    read_state::LocalStates,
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
        Self::load_with(path, |settings, data| {
            Ok(Arc::new(app_github(settings, data)?))
        })
    }

    /// The instance settings of `path`, and GitHub with `token` alone,
    /// reading the repository `repo` only: a root run's, which reads nothing
    /// of the secret area (the App's key above all).
    ///
    /// # Errors
    ///
    /// When the settings cannot be read or are invalid.
    pub fn load_reading(path: &Path, token: &str, repo: &str) -> anyhow::Result<Self> {
        Self::load_with(path, |settings, _| {
            let github = HttpGitHub::new(&settings.github.url);
            let token = Some(token.to_owned());
            Ok(Arc::new(github.with_token(token, vec![repo.to_owned()])))
        })
    }

    fn load_with(
        path: &Path,
        github: impl FnOnce(&Settings, &Path) -> anyhow::Result<Arc<HttpGitHub>>,
    ) -> anyhow::Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        // refused, naming the file, before anything of the data directory is opened
        let named = || format!("the instance settings {}", path.display());
        let mut settings = Settings::from_yaml(&text).with_context(named)?;
        // a relative env file is the settings' neighbour, whatever directory a process runs in
        let dir = std::path::absolute(path)?.parent().map(Path::to_path_buf);
        if let (Some(local), Some(dir)) = (settings.cloud.local.as_mut(), dir) {
            local.env_file = local
                .env_file
                .take()
                .map(|f| dir.join(f).display().to_string());
        }
        let data = PathBuf::from(&settings.local().with_context(named)?.data);
        let http = github(&settings, &data)?;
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
        let builder = self.builders()?;
        let hooks = self.http.clone();
        let (secrets, states) = (builder.clone(), self.states());
        let ops = Ops::new(
            Providers {
                settings: self.settings,
                store: self.store,
                github: self.github,
                executor: Arc::new(executor),
                images: Arc::new(images),
                builder,
                registry: Arc::new(registry),
                state: Arc::new(LocalState {
                    state_dir: self.data.join("state"),
                }),
                clock: Arc::new(SystemClock),
            },
            identity(std::process::id())?,
        );
        Ok(ops
            .with_hooks(hooks)
            .with_secrets(secrets)
            .with_states(states))
    }

    /// # Errors
    ///
    /// Invalid builder settings or missing local capabilities.
    pub fn builders(&self) -> anyhow::Result<Arc<crate::builders::Catalog>> {
        let buildx = Arc::new(self.buildx());
        crate::builders::Connections {
            instance: self.instance(),
            clock: Arc::new(SystemClock),
            github_api: self.settings.github.url.clone(),
            google: None,
            delivery: Arc::new(crate::builders::DockerPull(self.launcher.clone())),
            buildx: Some(buildx.clone()),
            assets: buildx,
            secrets: self.env_secrets(),
        }
        .compose(&self.settings.builder)
    }

    /// The local builder of images and asset bundles.
    #[must_use]
    pub fn buildx(&self) -> Buildx {
        Buildx {
            launcher: self.launcher.clone(),
            binary: "buildx".into(),
            docker: "docker".into(),
            instance: self.instance(),
            secrets: self.env_secrets(),
        }
    }

    /// The `IaC` binaries: kept under `<data>/iac`, the shipped one the
    /// `tofu` on `PATH`.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn binaries(&self) -> anyhow::Result<Binaries> {
        Ok(Binaries {
            dir: self.data.join("iac"),
            source: self.settings.iac_releases.clone(),
            terraform_source: self.settings.terraform_releases.clone(),
            platform: binaries::platform(),
            shipped: on_path("tofu"),
            fetch: Arc::new(HttpFetch::new()?),
            clock: Arc::new(SystemClock),
        })
    }

    /// The `IaC` runner of the state files under `<data>/state`, its import
    /// commands naming the instance settings `settings`.
    #[must_use]
    pub fn tofu(&self, settings: &Path) -> Tofu {
        Tofu {
            clock: Arc::new(SystemClock),
            launcher: self.launcher.clone(),
            state_dir: self.data.join("state"),
            plugin_cache: self.data.join("plugins"),
            settings: settings.display().to_string(),
            left_locks: None,
        }
    }

    /// What `sandcastle import` runs with on the instance settings
    /// `settings`.
    ///
    /// # Errors
    ///
    /// As [`Local::binaries`].
    pub fn import(&self, settings: &Path) -> anyhow::Result<import::Import> {
        Ok(import::Import {
            store: self.store.clone(),
            secrets: self.env_secrets(),
            states: self.states(),
            registry: Arc::new(self.oci_registry()),
            builder: self.builders()?,
            binaries: self.binaries()?,
            tofu: self.tofu(settings),
        })
    }

    /// The instance's shared states: the state files
    /// `cloud.local.read_state` lists.
    #[must_use]
    pub fn states(&self) -> Arc<dyn SharedStates> {
        let local = self.settings.cloud.local.as_ref();
        Arc::new(LocalStates {
            listed: local.map(|l| l.read_state.clone()).unwrap_or_default(),
            data: self.data.clone(),
            state_dir: self.data.join("state"),
        })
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
