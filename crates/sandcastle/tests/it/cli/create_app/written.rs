//! Where the App's values go: the variables file of `bootstrap/gcp`, and the
//! local adapter's secret area with the settings' lines.

use sandcastle::local::Local;
use sandcastle_local::secrets::{
    GITHUB_APP_ID, GITHUB_APP_KEY, GITHUB_APP_SECRET, GITHUB_WEBHOOK_SECRET,
};

use super::*;

const VARIABLES: &str = "github-app.auto.tfvars.json";

/// How a key starts as GitHub gives it, in two parts: no key is committed.
const PKCS1: &str = concat!("-----BEGIN ", "RSA PRIVATE KEY-----\n");

/// The files of `dir` by name, each its owner's alone.
fn files(dir: &Path) -> BTreeMap<String, String> {
    let entries = std::fs::read_dir(dir).unwrap().map(Result::unwrap);
    let read = |entry: std::fs::DirEntry| {
        let mode = entry.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{}", entry.path().display());
        let name = entry.file_name().into_string().unwrap();
        (name, std::fs::read_to_string(entry.path()).unwrap())
    };
    entries.map(read).collect()
}

/// The instance settings with the printed `github` lines of `out`, and
/// `data` the adapter's data directory.
fn settings(out: &Out, data: &Path) -> String {
    let (_, printed) = out.stdout.split_once("take these lines:\n").unwrap();
    let (printed, _) = printed.split_once("left to do:").unwrap();
    let printed: Value = serde_yaml::from_str(printed).unwrap();
    let mut settings: Value = serde_yaml::from_str(&SETTINGS.replace("{instance}", "t")).unwrap();
    settings["github"] = printed["github"].clone();
    settings["cloud"]["local"]["data"] = data.to_str().unwrap().into();
    serde_yaml::to_string(&settings).unwrap()
}

/// The variables file holds every variable of the bootstrap that is the
/// App's, and the fake knows the App by its key.
#[tokio::test]
async fn the_variables_file_holds_each_variable_of_the_app() {
    let fake = Fake::new(false).await;
    let dir = tempfile::tempdir().unwrap();
    let args = target(&fake, "--bootstrap", dir.path());
    let (out, code) = created(&fake, &mut Web::new(&fake.base), &args, &[]).await;
    assert_eq!(out.code, 0, "{out:?}");
    let files = files(dir.path());
    assert_eq!(files.keys().collect::<Vec<_>>(), [VARIABLES]);
    let given: BTreeMap<String, String> = serde_json::from_str(&files[VARIABLES]).unwrap();
    let module = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../bootstrap/gcp/variables.tf");
    let module = std::fs::read_to_string(module).unwrap();
    let declared = module.lines().filter_map(|line| {
        let name = line.strip_prefix("variable \"")?.split('"').next()?;
        name.starts_with("github_").then(|| name.to_owned())
    });
    let mut declared: Vec<_> = declared.collect();
    declared.sort();
    assert!(declared.len() >= 8, "{declared:?}");
    assert_eq!(given.keys().cloned().collect::<Vec<_>>(), declared);

    let key = &given["github_app_key"];
    // as GitHub gives it
    assert!(key.starts_with(PKCS1));
    let (status, app) = app_of(&fake, &given["github_app_id"], key).await;
    assert_eq!(status, 200, "{app}");
    assert_eq!(app["client_id"], given["github_client_id"].as_str());
    let bot = format!("{}[bot]", app["slug"].as_str().unwrap());
    assert_eq!(given["github_bot"], bot);
    assert_eq!(app["external_url"], GCP_URL);
    hides(
        &out,
        &[
            &code,
            key,
            &given["github_app_client_secret"],
            &given["github_webhook_secret"],
        ],
    );
}

/// The local adapter starts from the secret area and the printed lines, and
/// GitHub takes what it signs: it knows the App, installed nowhere yet.
#[tokio::test]
async fn the_local_adapter_starts_from_what_was_written() {
    let fake = Fake::new(false).await;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("made/data");
    let args = target(&fake, "--data", &data);
    let (out, code) = created(&fake, &mut Web::new(&fake.base), &args, &[]).await;
    assert_eq!(out.code, 0, "{out:?}");
    let written = files(&data);
    assert_eq!(
        written.keys().collect::<Vec<_>>(),
        [
            GITHUB_APP_SECRET,
            GITHUB_APP_ID,
            GITHUB_APP_KEY,
            GITHUB_WEBHOOK_SECRET
        ]
    );
    let key = &written[GITHUB_APP_KEY];
    assert!(key.starts_with(PKCS1));
    let (status, app) = app_of(&fake, &written[GITHUB_APP_ID], key).await;
    assert_eq!(status, 200, "{app}");

    let path = dir.path().join("settings.yaml");
    std::fs::write(&path, settings(&out, &data)).unwrap();
    let local = Local::load(&path).unwrap();
    let github = &local.settings.github;
    assert_eq!(
        (github.url.as_str(), github.web.as_deref()),
        (fake.base.as_str(), Some(fake.base.as_str()))
    );
    assert_eq!(github.client_id.as_deref(), app["client_id"].as_str());
    assert_eq!(local.bot().unwrap().login, "an-app[bot]");
    let refused = local.github.default_branch("demo/hello").await.unwrap_err();
    let refused = format!("{refused:#}");
    assert!(refused.contains("not installed"), "{refused}");
    let (client, hook) = (&written[GITHUB_APP_SECRET], &written[GITHUB_WEBHOOK_SECRET]);
    hides(&out, &[&code, key, client, hook]);
}

/// Each value of GitHub's answer goes to its own name, in both targets.
#[tokio::test]
async fn each_value_goes_to_its_own_name() {
    let dir = tempfile::tempdir().unwrap();
    for option in ["--bootstrap", "--data"] {
        let fake = answering(201, an_app()).await;
        let dir = dir.path().join(&option[2..]);
        let mut command = Running::start(&target(&fake, option, &dir), &fake.clock);
        let mut web = Web::new(&fake.base);
        let local = web.open(&command.address().await).await;
        assert_eq!(web.submit(&local, &[]).await.status, 200);
        let out = command.end().await;
        assert_eq!(out.code, 0, "{out:?}");
        let files = files(&dir);
        let given = if option == "--data" {
            json!(files)
        } else {
            serde_json::from_str(&files[VARIABLES]).unwrap()
        };
        let expected = if option == "--data" {
            json!({
                "github-app-id": "77",
                "github-app-key": APP_KEY.0,
                "github-app-client-secret": "the client secret",
                "github-webhook-secret": "the webhook secret",
            })
        } else {
            json!({
                "github_url": fake.base,
                "github_web": fake.base,
                "github_app_id": "77",
                "github_app_key": APP_KEY.0,
                "github_app_client_secret": "the client secret",
                "github_webhook_secret": "the webhook secret",
                "github_client_id": "Iv23.an-app",
                "github_bot": "an-app[bot]",
            })
        };
        assert_eq!(given, expected);
        hides(
            &out,
            &[
                "the-code",
                "the client secret",
                "the webhook secret",
                &APP_KEY.0,
            ],
        );
    }
}
