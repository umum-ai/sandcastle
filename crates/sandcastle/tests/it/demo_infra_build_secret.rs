//! The two examples' build secret: one service of each example stack builds
//! with the build secret `pkg_token` (the local stand's `web` of `demo/web`,
//! Google Cloud's `hello` of `demo/hello`). Its Dockerfile takes the private
//! package's URL as the build arg `PKG_URL`, fetches it in a `RUN` that
//! mounts the secret, the secret its credential, and keeps only the
//! package in the image; the service's page shows it. The Dockerfiles'
//! shell is run here as written, its paths moved under a directory of the
//! test standing for the image, with doubles of `wget` and `httpd` (no
//! build, no container). The local example on the stand's harness hands
//! web's build the secret and the URL.

use std::{collections::BTreeMap, path::PathBuf, process::Command};

use sandcastle_core::staging::Status;
use serde_json::json;

use crate::handler::{PKG_TOKEN_VALUE, create, stack_change, stand_harness};
use crate::stand::{self, PACKAGE_URL, ROOT};

/// What the package server answers.
const PACKAGE: &str = "the-package-0123";
/// The secret the build mounts, here.
const TOKEN: &str = "the-token-4567";
/// `pkg:<TOKEN>` in base64, HTTP basic auth's credentials.
const BASIC: &str = "cGtnOnRoZS10b2tlbi00NTY3";

/// `wget`'s double: logs its arguments one per line, then writes the
/// package where `-O` says (stdout for `-`).
const WGET: &str = r#"#!/usr/bin/env bash
printf '%s\n' "$@" >"$ROOT/wget.args"
out=""
while (($#)); do [[ "$1" != -O ]] || out="$2"; shift; done
if [[ "$out" == - ]]; then echo "$PACKAGE"; else echo "$PACKAGE" >"$out"; fi
"#;

/// The Dockerfile of `repo` at `main`, its continued lines joined.
fn dockerfile(repo: &str) -> String {
    let path = format!("{ROOT}/demo/repos/{repo}/main/Dockerfile");
    std::fs::read_to_string(path).unwrap().replace("\\\n", " ")
}

/// The image's stand-in: a directory, its `bin` the doubles of `wget` and
/// `httpd` (which returns).
struct Image(tempfile::TempDir);

impl Image {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        for (name, text) in [("wget", WGET), ("httpd", "#!/bin/sh\n")] {
            std::fs::write(bin.join(name), text).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(bin.join(name), mode).unwrap();
        }
        std::fs::write(dir.path().join("secret"), TOKEN).unwrap();
        std::fs::write(dir.path().join("greeting.txt"), "greeting\n").unwrap();
        Self(dir)
    }

    fn at(&self, path: &str) -> PathBuf {
        self.0.path().join(path.trim_start_matches('/'))
    }

    /// `script` with the image's paths under this directory, run by `sh`
    /// with the build args `args`.
    fn sh(&self, script: &str, args: &[(&str, &str)]) {
        let mut script = script.replace("/run/secrets/pkg_token", "/secret");
        for path in ["/secret", "/package.txt", "/greeting.txt", "/www"] {
            script = script.replace(path, &self.at(path).display().to_string());
        }
        let path = format!(
            "{}:{}",
            self.at("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let out = Command::new("sh")
            .args(["-c", &script])
            .env("PATH", path)
            .env("ROOT", self.0.path())
            .env("PACKAGE", PACKAGE)
            .env_remove("PKG_URL")
            .envs(args.iter().copied())
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{script}: {err}");
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.at(path)).unwrap_or_default()
    }

    /// `wget`'s arguments, none when it did not run.
    fn wget(&self) -> Vec<String> {
        self.read("wget.args").lines().map(str::to_owned).collect()
    }

    /// Every file of the image but the secret's mount and the doubles'.
    fn files(&self) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        let mut dirs = vec![self.0.path().to_owned()];
        while let Some(d) = dirs.pop() {
            for entry in std::fs::read_dir(d).unwrap() {
                let path = entry.unwrap().path();
                let name = path.strip_prefix(self.0.path()).unwrap();
                let name = name.to_str().unwrap().to_owned();
                if path.is_dir() {
                    if name != "bin" {
                        dirs.push(path);
                    }
                } else if name != "secret" && name != "wget.args" {
                    files.insert(name, std::fs::read_to_string(path).unwrap());
                }
            }
        }
        files
    }
}

/// The Dockerfile's one `RUN` mounting `pkg_token`: its mount flag and its
/// shell, the stage it runs in declaring `ARG PKG_URL` before it. The
/// secret is read nowhere else, and no `ENV` or `ARG` holds it.
fn fetch(text: &str) -> (String, String) {
    let code = text.lines().map(str::trim).filter(|l| !l.starts_with('#'));
    let lines: Vec<&str> = code.collect();
    let runs: Vec<usize> = (0..lines.len())
        .filter(|&i| lines[i].contains("pkg_token") || lines[i].contains("/run/secrets"))
        .collect();
    assert_eq!(runs.len(), 1, "{text}");
    let at = runs[0];
    let rest = lines[at].strip_prefix("RUN --mount=").expect(lines[at]);
    let (mount, script) = rest.split_once(' ').unwrap();
    let stage = lines[..at]
        .iter()
        .rposition(|l| l.starts_with("FROM "))
        .unwrap();
    let arg = lines[stage..at]
        .iter()
        .any(|l| l.starts_with("ARG PKG_URL"));
    assert!(arg, "ARG PKG_URL in the stage of {}", lines[at]);
    for l in &lines {
        let declares = l.starts_with("ENV ") || l.starts_with("ARG ");
        assert!(!(declares && l.to_lowercase().contains("token")), "{l}");
    }
    (format!("--mount={mount}"), script.to_owned())
}

/// The shell of the Dockerfile's `CMD ["sh", "-c", <shell>]`.
fn cmd(text: &str) -> String {
    let line = text.lines().find(|l| l.starts_with("CMD ")).unwrap();
    let argv: Vec<String> = serde_json::from_str(&line[4..]).unwrap();
    assert_eq!(argv[..2], ["sh", "-c"]);
    argv[2].clone()
}

/// The page the service writes at its start, from the image built here.
fn page(image: &Image, text: &str) -> String {
    image.sh(&cmd(text), &[]);
    image.read("/www/index.html")
}

/// The image holds the package, and nothing of the secret: no file of it,
/// the page included.
fn kept_no_secret(image: &Image, secret: &str) {
    let files = image.files();
    assert!(files.contains_key("package.txt"), "{files:?}");
    for (name, text) in &files {
        assert!(!text.contains(secret), "{name}: {text}");
    }
}

/// The local example's web: the package fetched from `PKG_URL` with HTTP
/// basic auth, user `pkg`, the secret its password (a mount the build
/// requires); the image keeps the package, and its page shows it.
#[test]
fn demo_infra_build_secret_local_web_fetches_with_basic_auth_and_shows_the_package() {
    let text = dockerfile("demo/web");
    let (mount, script) = fetch(&text);
    assert_eq!(mount, "--mount=type=secret,id=pkg_token,required=true");
    let image = Image::new();
    image.sh(&script, &[("PKG_URL", PACKAGE_URL)]);
    assert_eq!(
        image.wget(),
        [
            "-q",
            "-O",
            &image.at("/package.txt").display().to_string(),
            "--header",
            &format!("Authorization: Basic {BASIC}"),
            PACKAGE_URL,
        ]
    );
    assert_eq!(image.read("/package.txt"), format!("{PACKAGE}\n"));
    let shown = page(&image, &text);
    assert!(shown.contains(&format!("package: {PACKAGE}\n")), "{shown}");
    kept_no_secret(&image, TOKEN);
    kept_no_secret(&image, BASIC);
}

/// Google Cloud's hello: the package fetched from `PKG_URL` (a Cloud
/// Storage object's media URL) with the secret, the builder's access
/// token, as a bearer token, in a stage of its own whose package alone the
/// image copies; its page shows it. Without `PKG_URL` (the local stand's
/// hello) nothing is fetched and the page shows `none`.
#[test]
fn demo_infra_build_secret_gcp_hello_fetches_with_a_bearer_token_and_shows_the_package() {
    let text = dockerfile("demo/hello");
    let (mount, script) = fetch(&text);
    assert_eq!(mount, "--mount=type=secret,id=pkg_token");
    let copy = "COPY --from=package /package.txt /package.txt";
    assert!(text.lines().any(|l| l == copy), "{text}");
    let url = "https://storage.googleapis.com/storage/v1/b/b/o/stand%2Fpackage.txt?alt=media";
    let image = Image::new();
    image.sh(&script, &[("PKG_URL", url)]);
    let bearer = format!("Authorization: Bearer {TOKEN}");
    assert_eq!(image.wget(), ["-q", "-O", "-", "--header", &bearer, url]);
    assert_eq!(image.read("/package.txt"), format!("{PACKAGE}\n"));
    let shown = page(&image, &text);
    assert!(shown.contains(&format!("package: {PACKAGE}\n")), "{shown}");
    kept_no_secret(&image, TOKEN);

    let local = Image::new();
    local.sh(&script, &[]);
    assert_eq!(local.wget(), Vec::<String>::new());
    assert_eq!(local.read("/package.txt"), "none\n");
    assert!(page(&local, &text).contains("package: none\n"));
}

/// The local example on the stand's harness: web's build gets the build
/// secret `pkg_token` from the env file's `pkg-token` and the package's URL
/// as `PKG_URL`; no other service gets a secret, and the result names no
/// token.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn demo_infra_build_secret_local_web_is_built_with_the_secret_and_the_url() {
    let h = stand_harness(&stand::yaml());
    stack_change(&h, "main");
    let waiting = create(&h, json!({})).await;
    assert_eq!(waiting.status, Status::AwaitingApproval, "{waiting:?}");
    let (status, body) = h
        .approve_as(crate::common::APPROVER, &waiting.approval.unwrap().id)
        .await;
    assert_eq!(status, 200, "{body}");
    let result = h.run("walk", waiting.seq).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    let builds = h.builder.builds.lock().unwrap().clone();
    let web: Vec<_> = builds
        .iter()
        .filter(|b| b.request.args.contains_key("PKG_URL"))
        .collect();
    assert_eq!(web.len(), 1, "{builds:#?}");
    let request = &web[0].request;
    assert_eq!(request.args["PKG_URL"], PACKAGE_URL);
    let secrets: Vec<_> = request.secrets.iter().collect();
    assert_eq!(
        secrets,
        [(&"pkg_token".to_owned(), &"pkg-token".to_owned())]
    );
    assert!(web[0].greeting.starts_with("web from main"), "{:?}", web[0]);
    let others = builds.iter().filter(|b| b.request.secrets.is_empty());
    assert_eq!(others.count(), builds.len() - 1, "{builds:#?}");
    let text = serde_json::to_string(&result).unwrap();
    assert!(!text.contains(PKG_TOKEN_VALUE), "{text}");
}
