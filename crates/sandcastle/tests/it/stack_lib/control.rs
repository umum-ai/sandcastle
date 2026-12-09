//! The printed config change of the control repository, the `IaC` configs,
//! and the printed source of `IaC` releases.

use super::*;

/// The stand's control repository, generated before the fake GitHub loads
/// it, read through the fake GitHub's own router: its default branch holds
/// the stand's config (with the stand's limits); `SANDCASTLE_CONFIG_CHANGE`,
/// copied as printed, switches it to each variant, which differs from the
/// stand's by its one file in what its name says (keeping the stand's TTL
/// and expiry interval), and back; a config it does not know is refused,
/// changing nothing. Each read asks for the raw media type, as `HttpGitHub`
/// does. On a stand of one staging, low-stagings would be the stand's own
/// config: the switch to it is refused, saying why.
#[tokio::test]
async fn the_printed_config_change_switches_the_control_repositorys_config() {
    use sandcastle_local::fake_github::{Repos, router};
    use std::time::Duration;

    let s = Stand::new();
    let script = "source scripts/stack-lib.sh && check_limits && control_repo host http://host:4250/package.txt";
    let limits = "SANDCASTLE_TTL=2m SANDCASTLE_EXPIRY_INTERVAL=30s";
    let (code, _, err) = s.lib(&format!(
        "env -u SANDCASTLE_STAGINGS {limits} bash -c 'set -euo pipefail; {script}'"
    ));
    assert_eq!(code, 0, "{err}");
    let repos = Repos::load(&s.dir().join("control")).unwrap();
    let app = router(repos.with_default_branches(s.dir().join("default-branches")));
    let (branch, stand, problems) = control_head(&app).await;
    assert_eq!(branch, "main");
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(stand.allow, ["demo-agent", "demo-approver", "demo-reader"]);
    let stagings = stand.limits.stagings;
    assert!(stagings > 1, "the stand's default limit, {stagings}");

    let command = printed(&s, "SANDCASTLE_CONFIG_CHANGE");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .status()
            .unwrap()
            .code()
    };
    for (variant, allow, stagings, missing) in [
        (
            "no-agent",
            &["demo-approver", "demo-reader"][..],
            stagings,
            false,
        ),
        (
            "no-approver",
            &["demo-agent", "demo-reader"][..],
            stagings,
            false,
        ),
        (
            "low-stagings",
            &["demo-agent", "demo-approver", "demo-reader"][..],
            1,
            false,
        ),
        (
            "missing-repo",
            &["demo-agent", "demo-approver", "demo-reader"][..],
            stagings,
            true,
        ),
    ] {
        assert_eq!(run(variant), Some(0), "{variant}");
        let (branch, config, problems) = control_head(&app).await;
        assert_eq!(branch, variant);
        assert_eq!(config.allow, allow, "{variant}");
        assert_eq!(config.limits.stagings, stagings, "{variant}");
        assert_eq!(config.limits.ttl, Duration::from_secs(120), "{variant}");
        let interval = config.limits.expiry_interval;
        assert_eq!(interval, Duration::from_secs(30), "{variant}");
        assert_eq!(
            config.services.keys().collect::<Vec<_>>(),
            ["hello", "site", "web"]
        );
        if missing {
            assert_eq!(problems.len(), 1, "{problems:?}");
            assert!(
                problems[0].starts_with("repos does not list demo/site (the service site's)"),
                "{problems:?}"
            );
        } else {
            assert!(problems.is_empty(), "{variant}: {problems:?}");
        }
    }
    for wrong in ["nosuch", "main extra", "../main"] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
    }
    assert_eq!(control_head(&app).await.0, "missing-repo");
    assert_eq!(run(""), Some(0));
    let (branch, config, _) = control_head(&app).await;
    assert_eq!(branch, "main");
    assert_eq!(config.allow, stand.allow);

    // one staging: low-stagings is the stand's config, and is refused
    let (code, _, err) =
        s.lib("SANDCASTLE_STAGINGS=1 bash -c 'set -euo pipefail; source scripts/stack-lib.sh && control_repo host http://host:4250/package.txt'");
    assert_eq!(code, 0, "{err}");
    let out = Command::new("sh")
        .args(["-c", &format!("{command} low-stagings")])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("above 1"), "{err}");
    assert_eq!(control_head(&app).await.0, "main");
}

/// The fake GitHub's answer to a read of `path`, which asks for the raw media
/// type as `HttpGitHub` does.
async fn control_get(app: &axum::Router, path: String) -> axum::body::Bytes {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let request = Request::get(&path)
        .header("accept", "application/vnd.github.raw+json")
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200, "{path}");
    response.into_body().collect().await.unwrap().to_bytes()
}

/// The control repository's default branch, and the config it holds there
/// with its problems.
async fn control_head(
    app: &axum::Router,
) -> (String, sandcastle_core::config::Config, Vec<String>) {
    let repo: serde_json::Value =
        serde_json::from_slice(&control_get(app, "/repos/demo/control".into()).await).unwrap();
    let branch = repo["default_branch"].as_str().unwrap().to_owned();
    let path = format!("/repos/demo/control/contents/sandcastle.yaml?ref={branch}");
    let text = String::from_utf8(control_get(app, path).await.to_vec()).unwrap();
    let (config, problems) = sandcastle_core::config::Config::parse(&text).unwrap();
    (branch, config, problems)
}

/// The configs of the `IaC` binary: each parses with the `iac` or the problem
/// it is there to show.
#[test]
fn the_iac_configs_name_their_versions_or_their_problems() {
    for (variant, iac, problem) in [
        ("main", Some(("tofu", "1.13.11")), None),
        ("tofu-older", Some(("tofu", "1.12.13")), None),
        ("tofu-missing", Some(("tofu", "0.0.1")), None),
        ("tofu-tampered", Some(("tofu", "1.11.14")), None),
        ("terraform", Some(("terraform", "1.17.3")), None),
        ("terraform-missing", Some(("terraform", "0.0.1")), None),
        ("terraform-tampered", Some(("terraform", "1.17.2")), None),
        ("kubectl", None, Some("iac.binary: \"kubectl\"")),
        ("latest", None, Some("iac.version: \"latest\"")),
    ] {
        let text = lib_out(
            &format!("stack_control host http://host:4250/package.txt {variant}"),
            &[],
        );
        let (config, problems) = sandcastle_core::config::Config::parse(&text).unwrap();
        match problem {
            None => assert_eq!(problems, Vec::<String>::new(), "{variant}"),
            Some(problem) => {
                assert_eq!(problems.len(), 1, "{variant}: {problems:?}");
                assert!(problems[0].starts_with(problem), "{problems:?}");
            }
        }
        let named = config
            .iac
            .as_ref()
            .map(|i| (i.binary.as_str(), i.version.as_str()));
        if let Some(iac) = iac {
            assert_eq!(named, Some(iac), "{variant}");
        }
    }
}

/// The settings the stand writes name `OpenTofu`'s and `HashiCorp`'s releases;
/// `SANDCASTLE_IAC_SOURCE`, copied as printed, points both at the fake
/// GitHub's tampered or silent source, at a URL, and back, keeping every
/// other line; anything else is refused, changing nothing.
#[test]
fn the_printed_iac_source_points_the_settings_at_a_release_source() {
    let s = Stand::new();
    let (code, _, err) =
        s.lib(r#"stack_settings 4242 http://127.0.0.1:1 reg:5000 >"$STACK_DIR/settings.yaml""#);
    assert_eq!(code, 0, "{err}");
    let read = || {
        let text = std::fs::read_to_string(s.dir().join("settings.yaml")).unwrap();
        sandcastle_core::config::Settings::from_yaml(&text).unwrap()
    };
    let official = "https://github.com/opentofu/opentofu/releases/download";
    let hashicorp = "https://releases.hashicorp.com/terraform";
    assert_eq!(read().iac_releases, official);
    assert_eq!(read().terraform_releases, hashicorp);
    let command = printed(&s, "SANDCASTLE_IAC_SOURCE");
    let run = |args: &str| {
        Command::new("sh")
            .args(["-c", &format!("{command} {args}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .status()
            .unwrap()
            .code()
    };
    for (arg, tofu, terraform) in [
        (
            "tampered",
            "http://127.0.0.1:1/tampered-releases",
            "http://127.0.0.1:1/tampered-releases",
        ),
        (
            "silent",
            "http://127.0.0.1:1/silent-releases",
            "http://127.0.0.1:1/silent-releases",
        ),
        (
            "http://10.0.0.9:7/r",
            "http://10.0.0.9:7/r",
            "http://10.0.0.9:7/r",
        ),
        ("official", official, hashicorp),
    ] {
        assert_eq!(run(arg), Some(0), "{arg}");
        let settings = read();
        assert_eq!(settings.iac_releases, tofu, "{arg}");
        assert_eq!(settings.terraform_releases, terraform, "{arg}");
        assert_eq!(settings.control.repo, "demo/control");
        assert_eq!(settings.public_url, "http://127.0.0.1:4242");
    }
    for wrong in ["", "nosuch", "ftp://x", "'http://a b'", "official tampered"] {
        assert_eq!(run(wrong), Some(2), "{wrong}");
        assert_eq!(read().iac_releases, official, "{wrong}");
        assert_eq!(read().terraform_releases, hashicorp, "{wrong}");
    }
}

/// The fake GitHub's tampered release source, in `OpenTofu`'s layout (tag
/// `v<version>`, `tofu_…`) and Terraform's (tag `<version>`, `terraform_…`):
/// what its SHA256SUMS publishes for each platform's archive is not the
/// SHA-256 of the archive it serves, so the product's download refuses it;
/// other files, and a file under the other layout's tag, are not there.
/// Its route serves exactly those files.
#[tokio::test]
async fn the_tampered_sources_archives_do_not_match_the_checksums_it_serves() {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use sandcastle_core::binaries;
    use sandcastle_local::fake_github::{Repos, router, tampered};
    use tower::ServiceExt;

    let repos = tempfile::tempdir().unwrap();
    let app = router(Repos::load(repos.path()).unwrap());
    let get = async |path: &str| {
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, body.to_vec())
    };

    for (binary, version, tag) in [
        ("tofu", "1.11.14", "v1.11.14"),
        ("terraform", "1.17.2", "1.17.2"),
    ] {
        let source = "http://gh/tampered-releases";
        let (_, sums, _) = binaries::urls(binary, source, version, "linux_amd64");
        let sums = sums.rsplit('/').next().unwrap().to_owned();
        assert_eq!(sums, format!("{binary}_{version}_SHA256SUMS"));
        let published = String::from_utf8(tampered(tag, &sums).unwrap()).unwrap();
        for platform in ["linux_amd64", "linux_arm64", "darwin_arm64"] {
            let (zip, _, file) = binaries::urls(binary, source, version, platform);
            assert!(zip.contains(&format!("/{tag}/{file}")), "{zip}");
            let published = binaries::published(&published, &file).unwrap();
            let served = tampered(tag, &file).unwrap();
            assert_ne!(binaries::sha256(&served), published, "{binary} {platform}");
        }
        assert_eq!(
            tampered(tag, &format!("{binary}_{version}_windows_amd64.exe")),
            None
        );
        let (_, _, file) = binaries::urls(binary, source, version, "linux_amd64");
        for file in [sums, file] {
            let served = get(&format!("/tampered-releases/{tag}/{file}")).await;
            assert_eq!(served, (200, tampered(tag, &file).unwrap()), "{file}");
        }
    }
    assert_eq!(
        get("/tampered-releases/v1.17.2/terraform_1.17.2_SHA256SUMS")
            .await
            .0,
        404
    );
    // the other layout's tag finds nothing
    assert_eq!(tampered("1.11.14", "tofu_1.11.14_SHA256SUMS"), None);
    assert_eq!(tampered("v1.17.2", "terraform_1.17.2_SHA256SUMS"), None);
}
