//! Where the App's values go, as the next step takes them: a variables file
//! of `bootstrap/gcp`, or the local adapter's secret area.

use std::{
    fmt::Write as _,
    path::{Path, PathBuf},
};

use clap::Args;
use sandcastle_local::{
    new_files::{check_new, write_all_new},
    secrets::{GITHUB_APP_ID, GITHUB_APP_KEY, GITHUB_APP_SECRET, GITHUB_WEBHOOK_SECRET},
};
use serde_json::json;

use super::{App, GitHub, Res, said};

/// The variables file: tofu reads a `*.auto.tfvars.json` of its directory by
/// itself.
const VARIABLES: &str = "github-app.auto.tfvars.json";

/// The directory the files are made in, each only while absent.
#[derive(Args, Debug)]
#[group(required = true, multiple = false)]
pub(super) struct Target {
    /// The directory tofu applies bootstrap/gcp in: its github_* variables
    /// go there, in github-app.auto.tfvars.json.
    #[arg(long, value_name = "DIR")]
    bootstrap: Option<PathBuf>,
    /// The local adapter's data directory (its settings' `data`): the App's
    /// id, key and secrets go there, and the settings' `github` lines are
    /// printed.
    #[arg(long, value_name = "DIR")]
    data: Option<PathBuf>,
}

impl Target {
    fn dir(&self) -> &Path {
        let dir = self.bootstrap.as_ref().or(self.data.as_ref());
        dir.expect("clap requires one of them")
    }

    const fn names(&self) -> &'static [&'static str] {
        if self.bootstrap.is_some() {
            &[VARIABLES]
        } else {
            &[
                GITHUB_APP_ID,
                GITHUB_APP_KEY,
                GITHUB_APP_SECRET,
                GITHUB_WEBHOOK_SECRET,
            ]
        }
    }

    /// Refuses a destination that holds one of the files or takes none.
    pub(super) fn check(&self) -> Res<()> {
        check_new(self.dir(), self.names()).map_err(|e| {
            said(format!(
                "{e:#}: nothing was asked of GitHub; give another directory, or move that aside"
            ))
        })
    }

    /// Makes the files of `app`, all or none: what to say of them.
    pub(super) fn write(&self, app: &App, github: &GitHub) -> anyhow::Result<String> {
        let contents = if self.bootstrap.is_some() {
            let variables = json!({
                "github_url": github.api,
                "github_web": github.web,
                "github_app_id": app.get("id"),
                "github_app_key": app.get("pem"),
                "github_app_client_secret": app.get("client_secret"),
                "github_webhook_secret": app.get("webhook_secret"),
                "github_client_id": app.get("client_id"),
                "github_bot": app.bot(),
            });
            vec![format!("{variables:#}\n")]
        } else {
            let values = ["id", "pem", "client_secret", "webhook_secret"];
            values.map(|name| app.get(name).to_owned()).to_vec()
        };
        let files: Vec<_> = (self.names().iter().copied())
            .zip(contents.into_iter().map(String::into_bytes))
            .collect();
        write_all_new(self.dir(), &files)?;
        let mut said = String::new();
        for name in self.names() {
            let _ = writeln!(said, "wrote {}", self.dir().join(name).display());
        }
        if self.bootstrap.is_some() {
            said += "tofu reads it there: the App's variables of bootstrap/gcp\n";
        } else {
            let settings = json!({"github": {
                "url": github.api,
                "web": github.web,
                "client_id": app.get("client_id"),
                "bot": app.bot(),
            }});
            said += "the instance settings take these lines:\n";
            said += &serde_yaml::to_string(&settings)?;
        }
        Ok(said)
    }
}
