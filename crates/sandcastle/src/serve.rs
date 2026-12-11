//! `serve` and `reconcile` on either adapter.
//!
//! What they start from ([`Started`]: the local adapter's [`crate::local`], the `gcp` adapter's
//! [`crate::gcp`]) and what they do with it.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, bail};
use axum::middleware::from_fn_with_state;
use sandcastle_core::{config::Settings, ops::Ops};
use sandcastle_gcp::process::Process;
use sandcastle_github::{Bot, HttpDocuments, HttpGitHub};
use sandcastle_local::secrets::{GITHUB_WEBHOOK_SECRET, LINK_PASSWORD, secret, signing_key};

use crate::{gcp, local::Local};

/// An instance ready to serve or to run a pass.
pub struct Started {
    pub ops: Ops,
    pub settings: Arc<Settings>,
    /// GitHub, authenticated as the App: the one client of the process.
    pub http: Arc<HttpGitHub>,
    /// The secret area: the signing key, the webhook secret, the link
    /// password, the App's.
    pub secrets: PathBuf,
    /// The process whose record makes its claims live (gcp); `None` on the
    /// local adapter, whose processes the system tells.
    pub process: Option<Arc<Process>>,
}

/// What `sandcastle reconcile` prints first: the pass and its process, the
/// text the `by` of an `expired` event it logs carries.
#[must_use]
pub fn header(ops: &Ops) -> String {
    format!("pass of sandcastle reconcile {}", ops.me)
}

/// `serve`'s router over `started`, the approvers `approvers`; its
/// reconciler loop is started only where `serve` is the reconciler (the
/// local adapter), not on gcp, where the scheduled pass is.
///
/// # Errors
///
/// As [`Started::router`].
pub fn serving(started: Started, approvers: Vec<String>) -> anyhow::Result<axum::Router> {
    let loops = started.process.is_none();
    let (ops, router) = started.router(approvers)?;
    if loops {
        tokio::spawn(async move { ops.background().await });
    }
    Ok(router)
}

/// The instance of the settings file `path`, by its `cloud.adapter`.
///
/// # Errors
///
/// When the settings cannot be read, name another adapter, or their
/// adapter cannot start (its error).
pub fn start(path: &Path) -> anyhow::Result<Started> {
    let path = std::path::absolute(path)?;
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let named = || format!("the instance settings {}", path.display());
    match Settings::from_yaml(&text)
        .with_context(named)?
        .cloud
        .adapter
        .as_str()
    {
        "gcp" => gcp::load(&path),
        "local" => {
            let local = Local::load(&path)?;
            let (settings, http, secrets) = (
                local.settings.clone(),
                local.http.clone(),
                local.data.clone(),
            );
            let ops = local.ops(path)?;
            Ok(Started {
                ops,
                settings,
                http,
                secrets,
                process: None,
            })
        }
        other => bail!(
            "{}: cloud.adapter {other:?} is neither local nor gcp",
            named()
        ),
    }
}

impl Started {
    /// The App's bot, writing with the process's GitHub client as the
    /// account the settings name in `github.bot`.
    ///
    /// # Errors
    ///
    /// When the settings name no `github.bot`.
    pub fn bot(&self) -> anyhow::Result<Arc<Bot>> {
        let login = self.settings.github.bot.clone();
        let login = login.context("the instance settings name no github.bot, the App's bot")?;
        Ok(Arc::new(Bot {
            github: self.http.clone(),
            login,
        }))
    }

    /// `serve`'s router, the approvers `approvers`, and its Ops, whose
    /// background loop `serve` runs beside it on the local adapter
    /// ([`serving`]). With a process (gcp), every request first renews its
    /// record ([`gcp::awake`]), and last launches the pass it made due
    /// ([`gcp::launching`]).
    ///
    /// # Errors
    ///
    /// When the signing key cannot be made or read, a secret file is
    /// unreadable, shared or empty, or the settings name no bot.
    pub fn router(self, approvers: Vec<String>) -> anyhow::Result<(Arc<Ops>, axum::Router)> {
        let key = signing_key(&self.secrets)?;
        // Read once here; an unreadable, shared or empty file stops the start.
        let link_password = secret(&self.secrets, LINK_PASSWORD)?;
        let webhook_secret = secret(&self.secrets, GITHUB_WEBHOOK_SECRET)?;
        // The App's bot reads permissions and writes replies of commands by comment.
        let bot = self.bot()?;
        let ops = self.ops.with_documents(Arc::new(HttpDocuments::default()));
        let ops = Arc::new(ops.with_approvers(approvers).with_comments(bot));
        let router = sandcastle_server::router(
            ops.clone(),
            &key,
            link_password.as_deref(),
            webhook_secret.as_deref(),
        );
        let router = match self.process {
            Some(process) => {
                let launching = from_fn_with_state(ops.clone(), gcp::launching);
                router
                    .layer(launching)
                    .layer(from_fn_with_state(process, gcp::awake))
            }
            None => router,
        };
        Ok((ops, router))
    }

    /// The Ops of `sandcastle reconcile`, replying as the App's bot.
    ///
    /// # Errors
    ///
    /// When the settings name no bot.
    pub fn reconciler(self) -> anyhow::Result<Ops> {
        let bot = self.bot()?;
        Ok(self.ops.with_comments(bot))
    }
}
