//! The parts of a stand's processes: their world, the shipped `tofu`, their
//! instance settings and secrets.

use std::{os::unix::fs::PermissionsExt, path::Path, sync::Arc};

use async_trait::async_trait;
use sandcastle::gcp::{Passwd, World};
use sandcastle_core::{
    clock::ManualClock,
    config::Settings,
    faults::Faults,
    process::Launcher,
    providers::{Fetch, ProbeResponse, Prober},
};
use sandcastle_gcp::{Endpoints, credentials::Credentials};

use super::{
    IMAGES, INSTANCE, PROJECT, REGION, SHARED_STATE, SOURCE, STATE,
    secrets::{BUILD_GRANTED, GRANTED, TOKEN_SECRET},
};

pub fn write_secret(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

/// Every probe answers 200.
struct Up;

#[async_trait]
impl Prober for Up {
    async fn get(&self, _url: &str) -> anyhow::Result<ProbeResponse> {
        Ok(ProbeResponse {
            status: 200,
            body: "ok".into(),
        })
    }
}

/// No release is fetched: the image ships `tofu`.
struct NoReleases;

#[async_trait]
impl Fetch for NoReleases {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        anyhow::bail!("the stand downloads nothing: {url}")
    }
}

/// A world on the double at `base`, its `tofu` the file `dir/tofu`
/// ([`ship`]).
pub fn world(
    base: &str,
    credentials: Arc<Credentials>,
    clock: Arc<ManualClock>,
    dir: &Path,
    launcher: Arc<dyn Launcher>,
) -> World {
    let tofu = dir.join("tofu");
    World {
        apis: Endpoints::all(base),
        credentials,
        clock,
        launcher,
        prober: Arc::new(Up),
        fetch: Arc::new(NoReleases),
        tofu: Some(tofu),
        work: dir.join("work"),
        passwd: Passwd {
            path: dir.join("passwd"),
            uid: Some(0),
        },
        settings_path: "/secrets/settings/settings.yaml".into(),
        faults: Faults::default(),
    }
}

/// Writes the shipped `tofu` of the worlds in `dir`.
pub fn ship(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("tofu"), b"the shipped tofu\n").unwrap();
}

/// The instance settings on the double, GitHub at `github`, the secret
/// area `secrets`.
pub fn settings(secrets: &Path, github: &str) -> Settings {
    let secrets = secrets.display();
    let granted = GRANTED.join(", ");
    let build_granted = BUILD_GRANTED.join(", ");
    let listed = super::read_state::LISTED.join(", ");
    let text = format!(
        "version: 1
builder:
  provider: gcp_cloud_build
  gcp_cloud_build:
    project: {PROJECT}
    region: {REGION}
    source_bucket: {SOURCE}
    images_repository: {IMAGES}
    builder_account: b@p.iam.gserviceaccount.com
    build_secrets: [{build_granted}]
    build_token_secret: {TOKEN_SECRET}
cloud:
  adapter: gcp
  gcp: {{project: {PROJECT}, region: {REGION}, secrets: '{secrets}', store_bucket: store,
        state_bucket: {STATE}, images_repository: {IMAGES}, source_bucket: {SOURCE},
        instance: {INSTANCE}, converge_job: converge, roots_job: roots,
        reconcile_job: reconcile,
        roots_account: l@p.iam.gserviceaccount.com,
        service_account: s@p.iam.gserviceaccount.com, deployer_account: d@p.iam.gserviceaccount.com,
        builder_account: b@p.iam.gserviceaccount.com, runtime_account: r@p.iam.gserviceaccount.com,
        env_secrets: [{granted}], build_secrets: [{build_granted}],
        build_token_secret: {TOKEN_SECRET}, read_state: [{listed}, {SHARED_STATE}]}}
public_url: https://serve.test
github: {{url: {github:?}, client_id: Iv23.test, bot: 'sandcastle-stand[bot]'}}
control: {{repo: demo/control, path: sandcastle.yaml}}
"
    );
    Settings::from_yaml(&text).unwrap()
}
