//! The tampered release source of `IaC` binaries (`/tampered-releases/{tag}/{file}`).

use axum::{
    extract::Path as UrlPath,
    response::{IntoResponse, Response},
};

use super::request::not_found;

/// The tampered release source's file `file` of the release tagged `tag`.
///
/// The tampered release source's file `file` of the release tagged `tag`,
/// in the layout of the binary the file names: `OpenTofu`'s (tag
/// `v<version>`, `tofu_<version>_…`) or Terraform's (tag `<version>`,
/// `terraform_<version>_…`). Its `…_SHA256SUMS` publishes, for each
/// platform's `…_<os>_<arch>.zip`, the SHA-256 of one archive, and that
/// archive's URL answers another (its executable altered); the archive
/// holds an executable named `tofu` or `terraform`. `None` for any other
/// file, or one under the other layout's tag.
#[must_use]
pub fn tampered(tag: &str, file: &str) -> Option<Vec<u8>> {
    const PLATFORMS: [&str; 4] = ["linux_amd64", "linux_arm64", "darwin_amd64", "darwin_arm64"];
    use sandcastle_core::binaries::{sha256, zip};
    let (binary, version) = if file.starts_with("terraform_") {
        ("terraform", tag)
    } else {
        ("tofu", tag.strip_prefix('v')?)
    };
    let archive =
        |exe: &str| zip(&[(binary, format!("#!/bin/sh\n# {exe} {version}\n").as_bytes())]);
    let name = |platform: &str| format!("{binary}_{version}_{platform}.zip");
    if file == format!("{binary}_{version}_SHA256SUMS") {
        let published = sha256(&archive(binary));
        let lines = PLATFORMS.map(|p| format!("{published}  {}\n", name(p)));
        return Some(lines.concat().into_bytes());
    }
    PLATFORMS
        .iter()
        .any(|p| file == name(p))
        .then(|| archive("tampered"))
}

pub(super) async fn tampered_release(UrlPath((tag, file)): UrlPath<(String, String)>) -> Response {
    tampered(&tag, &file).map_or_else(|| not_found("Not Found"), IntoResponse::into_response)
}
