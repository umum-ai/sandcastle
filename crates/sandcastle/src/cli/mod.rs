//! The command-line client (PRD §6.4).
//!
//! `validate` runs offline (its own module); `create-app` creates the GitHub
//! App of an instance to be ([`create_app`]); `login`, `create`, `destroy`,
//! `status`, `wait`, `logs`, `list`, `approve`, `unlock`, `config` and
//! `approve-config` run against an instance, each command the REST route of
//! the same operation (`docs/rest.md`) with its answer printed as YAML in the
//! server's order of fields, and a refusal as `<code>: <message>` on standard
//! error.
//!
//! The instance is `--url`, else `SANDCASTLE_URL`: `https`, or plain `http`
//! to a loopback address only, checked before anything is sent; a path
//! prefix is kept, and every endpoint (REST and OAuth) is under it. No
//! redirect is followed, and no proxy is used: a credential goes to the
//! instance only. Every REST request carries the CLI's mark
//! (`Sandcastle-Surface: cli`).
//!
//! Tokens are kept per instance URL in a directory of the user's
//! ([`TOKEN_DIR`], else `$XDG_CONFIG_HOME/sandcastle/tokens`, else
//! `$HOME/.config/sandcastle/tokens`), one owner-only file per instance:
//! the access token, its expiry on the CLI's clock, and the refresh token of
//! a browser login. `SANDCASTLE_TOKEN` overrides them.
//!
//! The parts: [`command`] (the commands), [`at`] (the HTTP calls to an
//! instance), [`auth`] (the bearer, the token endpoint, the logins),
//! [`tokens`] (the token directory) and [`instance`] (the instance URL).

mod at;
mod auth;
mod command;
mod create_app;
mod instance;
mod loopback;
mod tokens;

use std::{
    collections::BTreeMap,
    io::{Read, Write},
    sync::Arc,
};

use clap::Parser;
use sandcastle_core::clock::{Clock, SystemClock};

pub use command::{Command, Instance};
pub use instance::instance_url;

/// The variable that points the CLI at another token directory.
pub const TOKEN_DIR: &str = "SANDCASTLE_TOKEN_DIR";

/// What a run of the CLI is given: its environment, standard streams and
/// the clock it judges a token's expiry by.
pub struct Context {
    pub vars: BTreeMap<String, String>,
    pub stdin: Box<dyn Read + Send + Sync>,
    pub stdout: Box<dyn Write + Send + Sync>,
    pub stderr: Box<dyn Write + Send + Sync>,
    pub clock: Arc<dyn Clock>,
}

impl Context {
    /// The process's own: its environment (the UTF-8 part), streams and the
    /// system clock.
    #[must_use]
    pub fn process() -> Self {
        let vars = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        Self {
            vars,
            stdin: Box::new(std::io::stdin()),
            stdout: Box::new(std::io::stdout()),
            stderr: Box::new(std::io::stderr()),
            clock: Arc::new(SystemClock),
        }
    }

    fn var(&self, name: &str) -> Option<&str> {
        self.vars
            .get(name)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }
}

#[derive(Parser)]
#[command(name = "sandcastle")]
struct Client {
    #[command(subcommand)]
    command: Command,
}

/// Parses `args` (without the program's name) as a command of the client
/// and runs it: its exit code.
pub async fn run<I, T>(args: I, mut cx: Context) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let args = std::iter::once("sandcastle".into()).chain(args.into_iter().map(Into::into));
    match Client::try_parse_from(args) {
        Ok(client) => execute(client.command, cx).await,
        Err(e) => {
            let _ = write!(cx.stderr, "{}", e.render());
            e.exit_code()
        }
    }
}

/// Runs `command`: its exit code (0, or 1 on any failure; `wait` also 1 on
/// an ending other than ready or destroyed).
pub async fn execute(command: Command, mut cx: Context) -> i32 {
    let code = match command.run(&mut cx).await {
        Ok(code) => code,
        Err(failure) => {
            let _ = writeln!(cx.stderr, "{failure}");
            1
        }
    };
    let _ = cx.stdout.flush();
    let _ = cx.stderr.flush();
    code
}

/// Why a command failed: a refusal of the instance (its REST or OAuth
/// error code and message), or something said plainly.
#[derive(Debug)]
enum Failure {
    Refused { code: String, message: String },
    Said(String),
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused { code, message } => write!(f, "{code}: {message}"),
            Self::Said(text) => f.write_str(text),
        }
    }
}

type Res<T> = Result<T, Failure>;

fn said(text: impl Into<String>) -> Failure {
    Failure::Said(text.into())
}

fn output(e: &std::io::Error) -> Failure {
    said(format!("writing standard output: {e}"))
}

/// An error with its sources, as one line.
fn chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(s) = source {
        text = format!("{text}: {s}");
        source = s.source();
    }
    text
}
