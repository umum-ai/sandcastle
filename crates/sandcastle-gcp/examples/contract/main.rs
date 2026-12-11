//! The contract tests of the `gcp` adapter against a real Google Cloud
//! project ([docs/gcp-tests.md](../../../../docs/gcp-tests.md#the-contract-tests)).
//!
//! An example, not a test: the gate builds and lints it and never runs it
//! (the xtask refuses a gate whose tests would). `mise run contract --
//! [point…]` runs it, with `SANDCASTLE_GCP_TEST_PROJECT` the project and
//! `GOOGLE_APPLICATION_CREDENTIALS` an `authorized_user` ADC file (or
//! `GOOGLE_OAUTH_ACCESS_TOKEN`); `SANDCASTLE_GCP_TEST_REGION` the region
//! (`europe-west1`). With no point named, it checks every one.
//!
//! A run first removes what an earlier one left under the suite's prefix,
//! then checks the points named, each giving a verdict (`true`: Google
//! answers as the adapter assumes, `false`: it does not) or breaking (no
//! verdict: the suite's fault, to repair and run again alone, or Google's
//! answer was not to be had), and removes all it made, whatever
//! the checks gave. It prints a line per point and exits 1 when one gave
//! `false` or broke, or something it made could not be removed.

mod api;
mod artifacts;
mod build;
mod cleanup;
mod grants;
mod recovery;
mod run;
mod tags;
mod tofu;

use std::{process::ExitCode, sync::Arc};

use sandcastle_core::clock::SystemClock;
use sandcastle_gcp::{Endpoints, credentials::Credentials};

use api::{Api, Bases};
use cleanup::Scope;

/// The prefix of every name the suite gives.
const PREFIX: &str = "sc-contract";

/// The points, by group: the checks of a group run together.
const POINTS: [(&str, &str); 11] = [
    ("run", "run-operation-execution"),
    ("run", "execution-template-args"),
    ("run", "cloud-run-execution-short-name"),
    ("build", "builds-tag-filter"),
    ("tofu", "init-lock-false"),
    ("tofu", "override-backend"),
    ("artifacts", "tagged-version-delete"),
    ("artifacts", "version-delete-operation"),
    ("cancelled", "contract_execution_cancelled"),
    ("etag", "contract_stale_etag"),
    ("tags", "contract_job_tag"),
];

/// The points a group checked: each a verdict, or why it broke.
pub type Checked = Vec<(&'static str, anyhow::Result<Verdict>)>;

/// A point's verdict: whether Google answers as the adapter assumes, and
/// what it answered.
pub struct Verdict {
    pub holds: bool,
    pub seen: String,
}

impl Verdict {
    /// The verdict of `claims`, each with whether it holds. The ones that do
    /// not come before what was `seen`: the end of `stack-e2e`'s output keeps
    /// only a verdict's beginning.
    fn of(claims: &[(&str, bool)], seen: String) -> Self {
        let broken: Vec<_> = (claims.iter().filter(|(_, holds)| !holds))
            .map(|(claim, _)| *claim)
            .collect();
        let holds = broken.is_empty();
        let seen = if holds {
            seen
        } else {
            format!("does not hold: {}.\n{seen}", broken.join("; "))
        };
        Self { holds, seen }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match contract().await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            println!("contract: {e:#}");
            ExitCode::FAILURE
        }
    }
}

/// `Ok(true)` when every point named holds and nothing is left.
async fn contract() -> anyhow::Result<bool> {
    let project = std::env::var("SANDCASTLE_GCP_TEST_PROJECT")
        .ok()
        .filter(|p| !p.is_empty())
        .ok_or_else(|| anyhow::anyhow!("SANDCASTLE_GCP_TEST_PROJECT names no project"))?;
    let region =
        std::env::var("SANDCASTLE_GCP_TEST_REGION").unwrap_or_else(|_| "europe-west1".into());
    let named: Vec<String> = std::env::args().skip(1).collect();
    if let Some(unknown) = named.iter().find(|n| !POINTS.iter().any(|(_, p)| p == *n)) {
        let all: Vec<_> = POINTS.iter().map(|(_, p)| *p).collect();
        anyhow::bail!("no point {unknown}: the points are {}", all.join(", "));
    }
    let selected = |point: &str| named.is_empty() || named.iter().any(|n| n == point);
    let groups: Vec<&str> = POINTS
        .iter()
        .filter(|(_, p)| selected(p))
        .map(|(g, _)| *g)
        .fold(Vec::new(), |mut all, g| {
            if !all.contains(&g) {
                all.push(g);
            }
            all
        });

    let api = Api {
        credentials: Arc::new(Credentials::from_env(Arc::new(SystemClock))?),
    };
    let google = Endpoints::google();
    let bases = Bases {
        storage: google.storage.clone(),
        run: google.run.clone(),
        artifacts: google.artifacts.clone(),
        resources: "https://cloudresourcemanager.googleapis.com".into(),
        iam: "https://iam.googleapis.com".into(),
    };
    let scope = Scope {
        api: &api,
        bases: &bases,
        project: &project,
        region: &region,
        prefix: PREFIX,
    };
    let run = format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs()
    );
    println!(
        "contract: project {project}, region {region}, run {run}, points {}",
        if named.is_empty() {
            "all".into()
        } else {
            named.join(" ")
        }
    );
    for name in cleanup::sweep(&scope).await? {
        println!("contract: removed {name}, left by an earlier run");
    }

    let mut whole = true;
    for group in groups {
        let checked = check(group, &scope, &google.build, &run).await;
        match checked {
            Ok(verdicts) => {
                for (point, verdict) in verdicts.into_iter().filter(|(p, _)| selected(p)) {
                    let verdict = match verdict {
                        Ok(verdict) => verdict,
                        Err(e) => {
                            whole = false;
                            println!("broke {point}: no verdict: {e:#}");
                            continue;
                        }
                    };
                    whole &= verdict.holds;
                    println!(
                        "verdict {point}: {}\n  {}",
                        verdict.holds,
                        verdict.seen.replace('\n', "\n  ")
                    );
                }
            }
            Err(e) => {
                whole = false;
                for (_, point) in POINTS.iter().filter(|(g, p)| *g == group && selected(p)) {
                    println!("broke {point}: no verdict: {e:#}");
                }
            }
        }
    }

    for name in cleanup::sweep(&scope).await? {
        println!("contract: removed {name}");
    }
    let left = cleanup::left(&scope).await?;
    if !left.is_empty() {
        println!("contract: left behind: {}", left.join(", "));
    }
    Ok(whole && left.is_empty())
}

/// The verdicts of the group `group`; `build` is Cloud Build's base, `run`
/// the run's own name.
async fn check(group: &str, scope: &Scope<'_>, build: &str, run: &str) -> anyhow::Result<Checked> {
    match group {
        "run" => run::check(scope).await,
        "build" => build::check(scope, build, run).await,
        "tofu" => tofu::check(scope).await,
        "artifacts" => artifacts::check(scope, run).await,
        "cancelled" => Ok(recovery::cancelled(scope).await),
        "etag" => Ok(recovery::stale_etag(scope).await),
        _ => Ok(tags::check(scope, run).await),
    }
}
