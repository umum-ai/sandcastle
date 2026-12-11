//! The commands of the client and what each runs.

use std::{collections::BTreeMap, io::Write, path::PathBuf};

use clap::{Args, Subcommand};
use reqwest::Method;
use sandcastle_core::config::parse_duration;

use super::{
    Context, Res,
    at::{At, Call},
    create_app::{self, CreateApp},
    output, said,
};

#[derive(Args, Debug)]
pub struct Instance {
    /// The instance's URL (else `SANDCASTLE_URL)`: https, or http to
    /// 127.0.0.1 or [`::1`]; it may carry a path prefix.
    #[arg(long)]
    pub(super) url: Option<String>,
}

/// The commands of the client.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Get a Sandcastle token for the instance and keep it for that
    /// instance: by the browser flow (prints the URL to open; a loopback
    /// listener takes the redirect), or with --github-token by exchanging a
    /// GitHub token read from standard input.
    Login {
        #[command(flatten)]
        instance: Instance,
        /// Read a GitHub token from standard input (e.g. `gh auth token |
        /// sandcastle login --github-token`) and exchange it; it is never
        /// stored.
        #[arg(long)]
        github_token: bool,
    },
    /// Create an instance's GitHub App by GitHub's manifest flow: prints a
    /// local page to open in a browser, which hands GitHub the App's
    /// description; the App's id, keys and secrets go into new files of
    /// --bootstrap or --data. It calls no instance, which need not exist yet.
    CreateApp(CreateApp),
    /// Create or update a staging: its handle.
    Create {
        #[command(flatten)]
        instance: Instance,
        /// The staging's name; with --basis it may be left out (the basis's
        /// `<repo>-<N>`), and a first word with `=` is then a ref.
        name: Option<String>,
        /// Refs of services, as <service>=<ref>: a branch, a commit SHA or
        /// #<PR> (a pull request, at its head).
        overrides: Vec<String>,
        /// The issue or pull request the command names, owner/repo#N: as a
        /// command by comment on it (the name from it, the staging bound to
        /// it, a PR's branches), with a comment of its own there.
        #[arg(long)]
        basis: Option<String>,
        /// The command's request id (sent as Idempotency-Key): the same
        /// command sent again answers the first answer.
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Destroy a staging: its handle.
    Destroy {
        #[command(flatten)]
        instance: Instance,
        name: String,
        /// The issue or pull request the command names, owner/repo#N, with
        /// a comment of its own there.
        #[arg(long)]
        basis: Option<String>,
        #[arg(long)]
        request_id: Option<String>,
    },
    /// The result block of a staging's latest seq.
    Status {
        #[command(flatten)]
        instance: Instance,
        name: String,
    },
    /// Wait for a seq (the latest by default) to end: its result block once
    /// terminal (`needs_attention` and `awaiting_approval` among them), at
    /// the timeout, or superseded at once. Exits 0 only on ready or
    /// destroyed.
    Wait {
        #[command(flatten)]
        instance: Instance,
        name: String,
        #[arg(long)]
        seq: Option<u64>,
        /// At most 15m, e.g. 90s or 10m.
        #[arg(long, default_value = "15m")]
        timeout: String,
    },
    /// The events of a seq (the latest by default), with the links to full
    /// output.
    Logs {
        #[command(flatten)]
        instance: Instance,
        name: String,
        #[arg(long)]
        seq: Option<u64>,
    },
    /// The live stagings.
    List {
        #[command(flatten)]
        instance: Instance,
    },
    /// Approve the content a staging waits on (approvers only): its id, as
    /// the result block's `approval.id` shows it.
    Approve {
        #[command(flatten)]
        instance: Instance,
        id: String,
    },
    /// Apply a pull request's plan set (approvers only), by its id as the
    /// PR's roots reply shows it: exactly its saved plans.
    Apply {
        #[command(flatten)]
        instance: Instance,
        id: String,
        /// The command's request id (sent as Idempotency-Key): the same
        /// command sent again answers its own admission again.
        #[arg(long)]
        request_id: Option<String>,
    },
    /// A pull request's long-lived roots (approvers and accounts of
    /// `allow`): its approval id and whether it is approved, each selected
    /// root's state, its plan sets, Sandcastle's merge record and GitHub's
    /// view of the PR.
    Roots {
        #[command(flatten)]
        instance: Instance,
        /// The pull request, owner/repo#N.
        pr: String,
    },
    /// Release the lock on a staging's `IaC` state that its seq waits on
    /// (approvers only), by its id as the result block's `attention.lock.id`
    /// shows it: the same seq goes on.
    Unlock {
        #[command(flatten)]
        instance: Instance,
        name: String,
        lock: String,
    },
    /// Release the hold of a long-lived root (approvers only), naming its
    /// repository and name: the pull request that held it, and whether the
    /// root is planned again for that PR.
    UnlockRoot {
        #[command(flatten)]
        instance: Instance,
        /// The root's repository, owner/repo.
        repo: String,
        /// The root's name in the config.
        root: String,
        /// The command's request id (sent as Idempotency-Key): the same
        /// command sent again answers its first answer.
        #[arg(long)]
        request_id: Option<String>,
    },
    /// Plan every long-lived root on its repository's default branch now
    /// (approvers and accounts of `allow`), whatever the day's drift plan
    /// did: the run, also when one runs already, its roots, and those
    /// skipped with the pull request holding each. With a run and a root:
    /// that root's output there (accounts of `allow`), as the drift issue
    /// links it.
    DriftPlan {
        #[command(flatten)]
        instance: Instance,
        /// The drift run to read, as the drift issue names it.
        #[arg(requires = "root")]
        run: Option<String>,
        /// The root whose output to read.
        root: Option<String>,
    },
    /// The instance's configs: the current one (its id and the control
    /// repository's commit it came from; null while nothing is approved)
    /// and the pending one (its id, commit, the link to its content and its
    /// problems; null when there is none).
    Config {
        #[command(flatten)]
        instance: Instance,
    },
    /// Approve the pending config (approvers only), by its id as `config`
    /// shows it: it becomes the current config.
    ApproveConfig {
        #[command(flatten)]
        instance: Instance,
        id: String,
    },
    /// Check a config and the code it points to offline, as its approval and
    /// a create's step `trust` would: no instance, token or network. Prints
    /// what it checked, or every problem and exits 1.
    Validate {
        /// The local copy of the project config from the control repository.
        #[arg(long)]
        config: PathBuf,
        /// A local checkout of a repository: of the stack's, and of each
        /// service's that has a module. Repeated.
        #[arg(long, value_name = "OWNER/REPO=DIR")]
        checkout: Vec<String>,
    },
}

impl Command {
    pub(super) async fn run(self, cx: &mut Context) -> Res<i32> {
        let mut code = 0;
        let answer = match self {
            Self::Login {
                instance,
                github_token,
            } => return login(cx, &instance, github_token).await,
            Self::CreateApp(asked) => return create_app::create_app(cx, asked).await,
            Self::Validate { config, checkout } => {
                let (out, err) = (&mut *cx.stdout, &mut *cx.stderr);
                let run = crate::validate::validate(&config, &checkout, out, err);
                return run.await.map_err(|e| output(&e));
            }
            Self::Create {
                instance,
                name,
                overrides,
                basis,
                request_id,
            } => {
                let body = create_body(name, overrides, basis)?;
                let call = Call::new(Method::POST, &["stagings"]).key(request_id);
                rest(cx, &instance, call.body(body)).await?
            }
            Self::Destroy {
                instance,
                name,
                basis,
                request_id,
            } => rest(cx, &instance, destroy(&name, basis, request_id)).await?,
            Self::Status { instance, name } => {
                rest(cx, &instance, Call::new(Method::GET, &["stagings", &name])).await?
            }
            Self::Wait {
                instance,
                name,
                seq,
                timeout,
            } => {
                let block = wait(cx, &instance, &name, seq, &timeout).await?;
                let status = block.get("status").and_then(serde_yaml::Value::as_str);
                if !matches!(status, Some("ready" | "destroyed")) {
                    code = 1;
                }
                block
            }
            Self::Logs {
                instance,
                name,
                seq,
            } => logs(cx, &instance, &name, seq).await?,
            Self::List { instance } => {
                rest(cx, &instance, Call::new(Method::GET, &["stagings"])).await?
            }
            Self::Approve { instance, id } => {
                rest(cx, &instance, Call::new(Method::POST, &["approvals", &id])).await?
            }
            Self::Apply {
                instance,
                id,
                request_id,
            } => {
                let call = Call::new(Method::POST, &["plan-sets", &id, "apply"]).key(request_id);
                rest(cx, &instance, call).await?
            }
            Self::Roots { instance, pr } => roots(cx, &instance, &pr).await?,
            Self::Unlock {
                instance,
                name,
                lock,
            } => {
                let path = ["stagings", name.as_str(), "unlock", lock.as_str()];
                rest(cx, &instance, Call::new(Method::POST, &path)).await?
            }
            Self::UnlockRoot {
                instance,
                repo,
                root,
                request_id,
            } => unlock_root(cx, &instance, &repo, &root, request_id).await?,
            Self::DriftPlan {
                instance,
                run,
                root,
            } => drift_plan(cx, &instance, run, root).await?,
            Self::Config { instance } => {
                rest(cx, &instance, Call::new(Method::GET, &["config"])).await?
            }
            Self::ApproveConfig { instance, id } => {
                rest(cx, &instance, Call::new(Method::POST, &["config", &id])).await?
            }
        };
        let text =
            serde_yaml::to_string(&answer).map_err(|e| said(format!("the answer as YAML: {e}")))?;
        cx.stdout
            .write_all(text.as_bytes())
            .map_err(|e| output(&e))?;
        Ok(code)
    }
}

/// `call` on the instance `instance` names: the answer.
async fn rest(cx: &Context, instance: &Instance, call: Call) -> Res<serde_yaml::Value> {
    At::new(instance, cx)?.rest(cx, call).await
}

/// The call of `destroy`: the staging `name`, the basis named, if any.
fn destroy(name: &str, basis: Option<String>, request_id: Option<String>) -> Call {
    let call = Call::new(Method::DELETE, &["stagings", name]).key(request_id);
    match basis {
        Some(basis) => call.query(&[("basis", basis)]),
        None => call,
    }
}

/// `roots`: the roots of the pull request `pr`, `owner/repo#N`.
async fn roots(cx: &Context, instance: &Instance, pr: &str) -> Res<serde_yaml::Value> {
    let basis = sandcastle_core::basis::Basis::parse(pr).map_err(|e| {
        said(format!(
            "{pr:?} is no pull request owner/repo#N: {}",
            e.message
        ))
    })?;
    let (owner, repo) = basis.repo.split_once('/').unwrap_or_default();
    let number = basis.number.to_string();
    let path = ["roots", owner, repo, number.as_str()];
    rest(cx, instance, Call::new(Method::GET, &path)).await
}

/// `unlock-root`: the release of the hold of `root` of `repo`, `owner/repo`.
async fn unlock_root(
    cx: &Context,
    instance: &Instance,
    repo: &str,
    root: &str,
    request_id: Option<String>,
) -> Res<serde_yaml::Value> {
    let Some((owner, name)) = repo.split_once('/') else {
        return Err(said(format!("{repo:?} is no repository owner/repo")));
    };
    let path = ["root-locks", owner, name, root, "unlock"];
    rest(cx, instance, Call::new(Method::POST, &path).key(request_id)).await
}

/// `drift-plan`: a drift plan now, or the output of `root` in `run`.
async fn drift_plan(
    cx: &Context,
    instance: &Instance,
    run: Option<String>,
    root: Option<String>,
) -> Res<serde_yaml::Value> {
    let call = match (&run, &root) {
        (Some(run), Some(root)) => Call::new(Method::GET, &["drift-plans", run, root]),
        _ => Call::new(Method::POST, &["drift-plans"]),
    };
    rest(cx, instance, call).await
}

/// `login`: the browser flow, or the exchange of a GitHub token.
async fn login(cx: &mut Context, instance: &Instance, github_token: bool) -> Res<i32> {
    let at = At::new(instance, cx)?;
    if github_token {
        at.login_exchange(cx).await?;
    } else {
        at.login_browser(cx).await?;
    }
    writeln!(cx.stdout, "logged in to {}", at.base).map_err(|e| output(&e))?;
    Ok(0)
}

/// The body of `create`: the staging's name (none only with a basis), its
/// `<service>=<ref>` overrides and its basis.
fn create_body(
    name: Option<String>,
    mut overrides: Vec<String>,
    basis: Option<String>,
) -> Res<serde_json::Value> {
    // with a basis, a first word that is a ref names no staging
    let name = match name {
        Some(name) if basis.is_some() && name.contains('=') => {
            overrides.insert(0, name);
            None
        }
        name => name,
    };
    if name.is_none() && basis.is_none() {
        return Err(said(
            "create names its staging, or gives --basis to take the name from",
        ));
    }
    let overrides = overrides
        .iter()
        .map(|o| match o.split_once('=') {
            Some((svc, r)) if !svc.is_empty() && !r.is_empty() => Ok((svc, r)),
            _ => Err(said(format!("an override is <service>=<ref>, not {o:?}"))),
        })
        .collect::<Res<BTreeMap<_, _>>>()?;
    let mut body = serde_json::json!({"overrides": overrides});
    for (field, value) in [("name", name), ("basis", basis)] {
        if let Some(value) = value {
            body[field] = value.into();
        }
    }
    Ok(body)
}

/// `wait`: the result block of the seq once it ends, or at the timeout.
async fn wait(
    cx: &Context,
    instance: &Instance,
    name: &str,
    seq: Option<u64>,
    timeout: &str,
) -> Res<serde_yaml::Value> {
    let at = At::new(instance, cx)?;
    let timeout = parse_duration(timeout).map_err(|e| {
        said(format!(
            "--timeout {timeout:?} is not a duration such as 90s, 10m or 15m: {e:#}"
        ))
    })?;
    let seq = at.seq(cx, name, seq).await?;
    let call = Call::new(Method::GET, &["stagings", name, "wait"]).query(&[
        ("seq", seq.to_string()),
        ("timeout_seconds", timeout.as_secs().to_string()),
    ]);
    at.rest(cx, call).await
}

/// `logs`: the events of the seq.
async fn logs(
    cx: &Context,
    instance: &Instance,
    name: &str,
    seq: Option<u64>,
) -> Res<serde_yaml::Value> {
    let at = At::new(instance, cx)?;
    let seq = at.seq(cx, name, seq).await?;
    let call =
        Call::new(Method::GET, &["stagings", name, "logs"]).query(&[("seq", seq.to_string())]);
    at.rest(cx, call).await
}
