//! The executables of the `IaC` binaries, and the release source they are
//! fetched from.

use std::{collections::BTreeMap, sync::Mutex};

use async_trait::async_trait;
use sandcastle_core::binaries;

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

impl FakeReleases {
    /// Publishes `tofu` `version` for `linux_amd64` under `source`: an
    /// archive holding `exe`, and the release's SHA256SUMS listing `listed`
    /// for it (`None`: the archive's own SHA-256). The archive's URL.
    pub fn publish(&self, source: &str, version: &str, exe: &[u8], listed: Option<&str>) -> String {
        self.publish_of("tofu", source, version, exe, listed)
    }

    /// Publishes `tofu` `version` for `platform` under `source`, as
    /// [`FakeReleases::publish`] does.
    #[allow(
        dead_code,
        reason = "only the Google Cloud world's tests, which include this file, use it"
    )]
    pub fn publish_for(&self, platform: &str, source: &str, version: &str, exe: &[u8]) {
        let (url, sums, file) = binaries::urls("tofu", source, version, platform);
        let archive = binaries::zip(&[("tofu", exe)]);
        let mut files = self.files.lock().unwrap();
        files.insert(
            sums,
            format!("{}  {file}\n", binaries::sha256(&archive)).into_bytes(),
        );
        files.insert(url, archive);
    }

    /// The same for `binary`, laid out as its publisher lays it out
    /// ([`binaries::urls`]), the archive holding `exe` as `binary`.
    pub fn publish_of(
        &self,
        binary: &str,
        source: &str,
        version: &str,
        exe: &[u8],
        listed: Option<&str>,
    ) -> String {
        let (url, sums, file) = binaries::urls(binary, source, version, "linux_amd64");
        let archive = binaries::zip(&[("LICENSE", b"MPL-2.0"), (binary, exe)]);
        let sum = listed.map_or_else(|| binaries::sha256(&archive), str::to_owned);
        let mut files = self.files.lock().unwrap();
        files.insert(sums, format!("{sum}  {file}\n").into_bytes());
        files.insert(url.clone(), archive);
        url
    }
}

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
