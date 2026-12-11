//! `serve`, `reconcile` and `converge` start from [`Local::load`], which
//! reads the GitHub App's id and key from the secret area: without either
//! they refuse to start, naming what is missing; `serve` and `reconcile`
//! need the App's bot account too.

use std::os::unix::fs::PermissionsExt;

use sandcastle::local::Local;
use sandcastle_local::secrets::{GITHUB_APP_ID, GITHUB_APP_KEY, app_key};

use crate::common::SETTINGS;

#[test]
fn serve_and_reconcile_refuse_to_start_without_the_apps_id_or_key() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let settings = dir.path().join("settings.yaml");
    let text = SETTINGS.replace("{instance}", "t");
    std::fs::write(
        &settings,
        text.replace("/nonexistent", data.to_str().unwrap()),
    )
    .unwrap();
    let refused = || format!("{:#}", Local::load(&settings).err().unwrap());

    let error = refused();
    let id = data.join(GITHUB_APP_ID);
    assert!(error.starts_with("no GitHub App id"), "{error}");
    assert!(error.contains(&id.display().to_string()), "{error}");
    std::fs::write(&id, "4242\n").unwrap();
    std::fs::set_permissions(&id, std::fs::Permissions::from_mode(0o600)).unwrap();
    let error = refused();
    assert!(error.starts_with("no GitHub App key"), "{error}");
    let key = data.join(GITHUB_APP_KEY);
    assert!(error.contains(&key.display().to_string()), "{error}");

    app_key(&data).unwrap();
    let local = Local::load(&settings).unwrap();
    let error = format!("{:#}", local.bot().err().unwrap());
    assert!(error.contains("github.bot"), "{error}");
}
