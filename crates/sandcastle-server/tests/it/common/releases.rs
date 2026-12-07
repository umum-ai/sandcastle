//! The executables of the `IaC` binaries, and the release source they are
//! fetched from.

use std::{collections::BTreeMap, sync::Mutex};

use async_trait::async_trait;

/// The bytes of a fake `tofu` executable that reports `version`; `build`
/// tells builds of one version apart.
pub fn exe(version: &str, build: &str) -> Vec<u8> {
    exe_of("tofu", version, build)
}

/// The bytes of a fake executable of `binary` (`tofu`, `terraform`) that
/// reports `<binary> <version>`.
pub fn exe_of(binary: &str, version: &str, build: &str) -> Vec<u8> {
    format!("{binary} {version}\n{build}\n").into_bytes()
}

/// The release source of `IaC` binaries: its answer to each URL fetched (none:
/// a 404, as GitHub answers for a release or file that does not exist);
/// with `refused` every fetch fails as a refused connection, with `hang`
/// none answers. `asked` records every URL fetched.
#[derive(Default)]
pub struct FakeReleases {
    pub files: Mutex<BTreeMap<String, Vec<u8>>>,
    pub refused: Mutex<bool>,
    pub hang: Mutex<bool>,
    pub asked: Mutex<Vec<String>>,
}

impl FakeReleases {}

#[async_trait]
impl sandcastle_core::providers::Fetch for FakeReleases {
    async fn get(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.asked.lock().unwrap().push(url.into());
        if *self.hang.lock().unwrap() {
            std::future::pending::<()>().await;
        }
        anyhow::ensure!(
            !*self.refused.lock().unwrap(),
            "error sending request for url ({url}): client error (Connect): Connection refused (os error 111)"
        );
        let file = self.files.lock().unwrap().get(url).cloned();
        file.ok_or_else(|| {
            anyhow::anyhow!("HTTP status client error (404 Not Found) for url ({url})")
        })
    }
}
