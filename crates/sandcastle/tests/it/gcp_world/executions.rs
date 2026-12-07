//! What an execution of the converge job does on the stand, as the run
//! double creates it: by its first argument, `converge` (the staging's
//! execution, told by [`Ended`]) or `remove` (the remover, told by
//! [`Removed`]), each on settings whose secret area is empty and in the
//! stand's world, stopping at the points `Stand::faults` arms.

use std::sync::Weak;

use sandcastle::gcp::Execution;
use sandcastle_core::staging::ResultBlock;
use sandcastle_gcp::{
    double::run::{End, Ran},
    executor::{REPOS_VAR, TOKEN_VAR},
};

use super::Stand;

/// What an execution of the converge job does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runs {
    /// Runs what its arguments say (`converge` or `remove`), then ends as
    /// it did.
    Converge,
    /// Ends failed at once, as a crashed container.
    Die,
    /// Runs and never ends, doing nothing.
    Idle,
}

/// An execution that ran `converge`: its name and what converge returned.
pub struct Ended {
    pub execution: String,
    pub result: Result<ResultBlock, String>,
}

/// An execution that ran `remove`: its name and its lines.
pub struct Removed {
    pub execution: String,
    pub lines: Result<Vec<String>, String>,
}

/// What the stand's execution `ran` does (see [`Runs`]): called by the run
/// double as the execution is created.
pub fn execution(stand: &Weak<Stand>, ran: Ran) {
    let Some(stand) = stand.upgrade() else { return };
    let runs = *stand.runs.lock().unwrap();
    match runs {
        Runs::Idle => {}
        Runs::Die => stand.google.run.end(&ran.name, End::Failed),
        Runs::Converge if ran.args[0] == "remove" => {
            tokio::spawn(async move {
                let (settings, world) = (stand.execution_settings(), stand.world());
                let lines = sandcastle::gcp::remove(settings, &world, ran.name.clone());
                let lines = lines.await.map_err(|e| format!("{e:#}"));
                stand.google.run.end(&ran.name, ended(lines.is_ok()));
                let _ = stand.removed_tell.send(Removed {
                    execution: ran.name,
                    lines,
                });
            });
        }
        Runs::Converge => {
            tokio::spawn(async move {
                let arg = |name: &str| {
                    let at = ran.args.iter().position(|a| a == name).unwrap();
                    ran.args[at + 1].clone()
                };
                let (name, seq) = (arg("--name"), arg("--seq").parse().unwrap());
                let execution = Execution {
                    id: ran.name.clone(),
                    token: ran.env.get(TOKEN_VAR).cloned(),
                    repos: ran.env.get(REPOS_VAR).map_or_else(Vec::new, |r| {
                        r.split_whitespace().map(str::to_owned).collect()
                    }),
                };
                let settings = stand.execution_settings();
                let world = stand.world();
                let result = sandcastle::gcp::converge(settings, &world, execution, &name, seq);
                let result = result.await.map_err(|e| format!("{e:#}"));
                stand.google.run.end(&ran.name, ended(result.is_ok()));
                let _ = stand.tell.send(Ended {
                    execution: ran.name,
                    result,
                });
            });
        }
    }
}

const fn ended(ok: bool) -> End {
    if ok { End::Succeeded } else { End::Failed }
}
