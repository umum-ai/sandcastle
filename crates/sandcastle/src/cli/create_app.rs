//! `create-app`: an instance's GitHub App, created by GitHub's manifest flow
//! (engineering/interfaces.md). The human opens the command's local [`page`], whose form
//! hands GitHub the App's manifest, and confirms there; GitHub sends the
//! browser back with a code, exchanged once for the App's id, key and
//! secrets, which go into the new files of the [`Target`].
//!
//! Whatever can be refused is refused before GitHub is asked for anything.
//! After that the App may exist while its values are lost (GitHub shows them
//! once), so each failure says to delete it. No message holds a code, a key
//! or a secret.

mod page;
mod target;

use std::{collections::BTreeMap, io::Write, net::Ipv4Addr, sync::Arc, time::Duration};

use clap::Args;
use reqwest::{StatusCode, header::CONTENT_LENGTH};
use sandcastle_core::{clock::Clock, pkce, replies::GITHUB_ANSWER};
use sandcastle_github::{API_VERSION, HttpGitHub};
use serde_json::Value;
use url::Url;

use super::{Context, Failure, Res, chain, instance::checked_url, output, said};
use target::Target;

/// How long the command waits for the browser: GitHub's limit of the whole
/// flow.
const WAIT: Duration = Duration::from_hours(1);

/// What `create-app` is given.
#[derive(Args, Debug)]
pub struct CreateApp {
    /// The instance's public URL, its settings' `public_url`: https, or http to
    /// a loopback address. Of bootstrap/gcp it is known before the apply:
    /// `https://<prefix>-serve-<project number>.<region>.run.app`.
    #[arg(long)]
    url: String,
    /// The App's name, unique on GitHub, whose page lets it be changed.
    #[arg(long)]
    name: String,
    /// The organisation that is to own the App, which is the repositories'
    /// own (else the account the browser is signed in to GitHub as).
    #[arg(long)]
    org: Option<String>,
    #[command(flatten)]
    target: Target,
    /// GitHub's REST API, the settings' `github.url`.
    #[arg(long, value_name = "URL", default_value = "https://api.github.com")]
    github_api: String,
    /// GitHub's web, the settings' `github.web`.
    #[arg(long, value_name = "URL", default_value = "https://github.com")]
    github_web: String,
}

/// The GitHub the App is created on, and its owner there.
struct GitHub {
    api: String,
    web: String,
    org: Option<String>,
}

impl GitHub {
    /// The page `path` under `base`.
    fn at(base: &str, path: &[&str]) -> Url {
        let mut url = Url::parse(base).expect("a checked URL");
        url.path_segments_mut()
            .expect("an http(s) URL has a path")
            .pop_if_empty()
            .extend(path);
        url
    }

    /// The page of the owner's Apps, or what is under it.
    fn apps(&self, rest: &[&str]) -> Url {
        let org = self.org.as_deref();
        let mut path = org.map_or_else(Vec::new, |org| vec!["organizations", org]);
        path.extend(["settings", "apps"]);
        path.extend(rest);
        Self::at(&self.web, &path)
    }

    /// `why` the App's values were not had, and the way on.
    fn lost(&self, why: &str) -> Failure {
        said(format!(
            "{why}. GitHub gives an App's values once: if the App was created, delete it at {}, then run the command again",
            self.apps(&[])
        ))
    }
}

/// What GitHub's answer must hold of the App.
const VALUES: [&str; 6] = [
    "id",
    "slug",
    "client_id",
    "client_secret",
    "webhook_secret",
    "pem",
];

/// The App created: each of [`VALUES`].
struct App(BTreeMap<&'static str, String>);

impl App {
    /// The App of GitHub's `answer`, or why it is none: a value that is not
    /// there (a webhook secret may be null), a key that signs nothing.
    fn of(answer: &Value, clock: Arc<dyn Clock>) -> Result<Self, String> {
        let values: BTreeMap<_, _> = VALUES
            .into_iter()
            .filter_map(|name| match &answer[name] {
                Value::String(text) if !text.is_empty() => Some((name, text.clone())),
                Value::Number(id) => Some((name, id.to_string())),
                _ => None,
            })
            .collect();
        let missing: Vec<_> = (VALUES.into_iter())
            .filter(|name| !values.contains_key(name))
            .collect();
        if !missing.is_empty() {
            return Err(format!("GitHub's answer holds no {}", missing.join(", ")));
        }
        HttpGitHub::new("")
            .with_app_key(&values["id"], &values["pem"], clock)
            .map_err(|_| "the key in GitHub's answer (pem) is no RSA key in PEM".to_owned())?;
        Ok(Self(values))
    }

    fn get(&self, name: &str) -> &str {
        &self.0[name]
    }

    /// The login of the App's bot.
    fn bot(&self) -> String {
        format!("{}[bot]", self.get("slug"))
    }
}

/// `create-app`: the App created and its values written.
pub(super) async fn create_app(cx: &mut Context, asked: CreateApp) -> Res<i32> {
    let public = checked_url("instance", &asked.url).map_err(said)?;
    let org = asked.org;
    let login = |org: &String| {
        let known = |c: u8| c.is_ascii_alphanumeric() || b"-_".contains(&c);
        !org.is_empty() && org.bytes().all(known)
    };
    if let Some(org) = org.as_ref().filter(|org| !login(org)) {
        return Err(said(format!("--org {org:?} is no organisation's login")));
    }
    let github = GitHub {
        api: checked_url("GitHub API", &asked.github_api).map_err(said)?,
        web: checked_url("GitHub web", &asked.github_web).map_err(said)?,
        org,
    };
    asked.target.check()?;

    let listening = |e| said(format!("listening on a loopback port: {e}"));
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .map_err(listening)?;
    let port = listener.local_addr().map_err(listening)?.port();
    let here = format!("http://127.0.0.1:{port}");
    let (path, state) = (format!("/{}", pkce::random()), pkce::random());
    let manifest = page::manifest(&asked.name, &public, &here);
    let page = page::page(&github, &asked.name, &manifest, &state);
    writeln!(
        cx.stdout,
        "Open this URL in a browser, signed in to {} as {}, to create the GitHub App {}:\n{here}{path}",
        github.web,
        (github.org.as_ref()).map_or_else(
            || "the account that is to own it".to_owned(),
            |org| format!("an owner of the organisation {org}")
        ),
        asked.name,
    )
    .and_then(|()| cx.stdout.flush())
    .map_err(|e| output(&e))?;

    let code = tokio::select! {
        code = page::returned(listener, &path, page, state) => code,
        () = cx.clock.sleep(WAIT) => Err(format!(
            "no browser came back from GitHub within {} minutes",
            WAIT.as_secs() / 60
        )),
    };
    let code = code.map_err(|why| github.lost(&why))?;
    let answer = tokio::select! {
        answer = exchange(&github, &code) => answer,
        () = cx.clock.sleep(GITHUB_ANSWER) => Err(format!(
            "GitHub did not answer the exchange of the App's code within {GITHUB_ANSWER:?}"
        )),
    };
    let app = answer.and_then(|answer| App::of(&answer, cx.clock.clone()));
    let app = app.map_err(|why| github.lost(&why))?;
    let wrote = asked.target.write(&app, &github).map_err(|e| {
        github.lost(&format!(
            "the App {} was created and its values could not be kept: {e:#}",
            app.get("slug")
        ))
    })?;
    writeln!(
        cx.stdout,
        "created the GitHub App {}, its bot {}\n{wrote}left to do: install it on the config's repositories and the control repository, at\n{}",
        app.get("slug"),
        app.bot(),
        GitHub::at(&github.web, &["apps", app.get("slug"), "installations", "new"]),
    )
    .map_err(|e| output(&e))?;
    Ok(0)
}

/// The App's values for `code`, which GitHub takes once: its answer, or why
/// there is none. The code is in the URL, which no message holds.
async fn exchange(github: &GitHub, code: &str) -> Result<Value, String> {
    let what = "the exchange of the App's code";
    let failed =
        |e: reqwest::Error| format!("{what} at {}: {}", github.api, chain(&e.without_url()));
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(failed)?;
    let url = GitHub::at(&github.api, &["app-manifests", code, "conversions"]);
    let response = client
        .post(url)
        .header("accept", "application/vnd.github+json")
        .header("x-github-api-version", API_VERSION)
        .header("user-agent", "sandcastle")
        .header(CONTENT_LENGTH, 0)
        .send()
        .await
        .map_err(failed)?;
    match response.status() {
        status if status.is_success() => {
            let body = response.bytes().await.map_err(failed)?;
            serde_json::from_slice(&body)
                .map_err(|_| format!("GitHub's answer to {what} is no JSON"))
        }
        status @ (StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY) => Err(format!(
            "GitHub refused {what} ({status}): it was used already, has expired (a code lives an hour) or is unknown there, GitHub does not say which"
        )),
        status => Err(format!("GitHub answered {what} {status}")),
    }
}
