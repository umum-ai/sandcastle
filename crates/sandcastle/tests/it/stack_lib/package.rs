//! The stands' private package, which each example's service fetches at
//! its build with the build secret `pkg_token`: on the local stand a
//! labelled container of the stand's docker serving it with basic auth, its
//! token in the instance's env file, its URL in the config, removed by
//! `stack-down`; on Google Cloud an object `gcp-up.sh` places in the source
//! bucket, its URL in the config, removed with that bucket by `gcp-down.sh`.

use super::gcp::A;
use super::gcp_shims::Shims;
use super::gcp_stand::{APIS, gcp_up, output, read};
use super::*;

/// The docker double: logs each call's arguments to `$DOCKER_LOG` and, for
/// a `run`, the token and package in its environment to `$DOCKER_LOG.env`;
/// the daemon picks port 4250 and bridge's gateway is 172.17.0.1; `ps`
/// lists the package's container.
const DOCKER: &str = r#"echo "$*" >>"$DOCKER_LOG"
case "$1" in
  run) echo "$PKG_TOKEN_VALUE $PACKAGE" >>"$DOCKER_LOG.env" ;;
  port) printf '0.0.0.0:4250\n[::]:4250\n' ;;
  network) echo 172.17.0.1 ;;
  ps) echo sandcastle-package-t ;;
esac"#;

/// A stand whose saved docker (bin/tools) is the double.
fn stand() -> (Stand, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let bin = s.state.path().join("fake");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("docker"),
        format!("#!/usr/bin/env bash\n{DOCKER}\n"),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        bin.display()
    ));
    assert_eq!(code, 0, "{err}");
    let log = s.state.path().join("docker.log");
    (s, log)
}

/// `package_up` for the publish host `host`: its code and output.
fn up(s: &Stand, log: &std::path::Path, host: &str) -> (i32, String, String) {
    s.lib(&format!(
        "export DOCKER_LOG={}; demo_secret && package_up {host}",
        log.display()
    ))
}

/// The start: the token added to the env file beside the env secret
/// (owner-only), the package made once, the container run labelled with
/// the instance (both in its environment, neither in its arguments), then
/// run again bound to the port the daemon picked; the URL at the publish
/// host and that port, which the config gives web as `PKG_URL` with the
/// build secret.
#[test]
fn the_start_runs_the_labelled_package_server_and_writes_the_token_and_the_url() {
    let (s, log) = stand();
    let (code, url, err) = up(&s, &log, "host.docker.internal");
    assert_eq!(code, 0, "{err}");
    assert_eq!(url, "http://host.docker.internal:4250/package.txt");

    let file = s.dir().join("data/env-secrets");
    let env = read(&file);
    let names: Vec<_> = env.lines().map(|l| l.split('=').next().unwrap()).collect();
    assert_eq!(names, ["demo-secret", "pkg-token"]);
    let token = env
        .lines()
        .nth(1)
        .unwrap()
        .strip_prefix("pkg-token=")
        .unwrap();
    assert_eq!(token.len(), 48, "{token}");
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions());
    assert_eq!(mode & 0o077, 0);
    let package = read(s.dir().join("package.txt"));
    assert_eq!(package.len(), 32, "{package}");

    let run = "run -d --name sandcastle-package-t --label sandcastle-instance=t --restart unless-stopped -e PKG_TOKEN_VALUE -e PACKAGE -p";
    let image = "mirror.gcr.io/library/busybox:1.37 sh -c";
    let calls = read(&log);
    let calls: Vec<_> = calls.lines().collect();
    assert_eq!(calls.len(), 4, "{calls:#?}");
    assert!(
        calls[0].starts_with(&format!("{run} 8080 {image} ")),
        "{calls:#?}"
    );
    assert_eq!(calls[1], "port sandcastle-package-t 8080/tcp");
    assert_eq!(calls[2], "rm -f sandcastle-package-t");
    assert!(
        calls[3].starts_with(&format!("{run} 4250:8080 {image} ")),
        "{calls:#?}"
    );
    let script = calls[3].split(" sh -c ").nth(1).unwrap();
    for step in [
        "/www/package.txt",
        "/:pkg:$PKG_TOKEN_VALUE",
        "exec httpd -f -p 8080 -h /www -c /etc/httpd.conf",
    ] {
        assert!(script.contains(step), "{step} in {script}");
    }
    assert!(!calls.iter().any(|c| c.contains(token)), "{calls:#?}");
    let given = format!("{token} {package}");
    assert_eq!(
        read(format!("{}.env", log.display()))
            .lines()
            .collect::<Vec<_>>(),
        [&given, &given]
    );

    // a second start keeps the token and the package
    let (code, _, err) = up(&s, &log, "host.docker.internal");
    assert_eq!(code, 0, "{err}");
    assert_eq!(read(&file), env);
    assert_eq!(read(s.dir().join("package.txt")), package);

    // the config: web's build arg and secret, the secret's source the token's name
    let (code, _, err) = s.lib(&format!("control_repo host.docker.internal {url}"));
    assert_eq!(code, 0, "{err}");
    let yaml = read(s.dir().join("control/demo/control/main/sandcastle.yaml"));
    let config = sandcastle_core::config::Config::from_yaml(&yaml).unwrap();
    let pairs = |m: &std::collections::BTreeMap<String, String>| {
        m.iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(pairs(&config.build_secrets), ["pkg_token=pkg-token"]);
    let web = &config.services["web"].build;
    assert_eq!(pairs(&web.args), [format!("PKG_URL={url}")]);
    assert_eq!(web.secrets, ["pkg_token"]);
    let hello = &config.services["hello"].build;
    assert!(hello.secrets.is_empty() && hello.args.is_empty());
    assert!(!yaml.contains(token), "{yaml}");
}

/// A publish host naming this machine's loopback, which no build's
/// container reaches: the URL is at docker's bridge gateway instead, never
/// a loopback address.
#[test]
fn the_package_url_is_never_the_loopback() {
    let (s, log) = stand();
    for host in ["localhost", "127.0.0.1", "::1"] {
        let (code, url, err) = up(&s, &log, host);
        assert_eq!(code, 0, "{err}");
        assert_eq!(url, "http://172.17.0.1:4250/package.txt", "{host}");
    }
    let calls = read(&log);
    let gateway = "network inspect bridge -f {{(index .IPAM.Config 0).Gateway}}";
    assert_eq!(calls.matches(gateway).count(), 3, "{calls}");
}

/// The stop: stack-down removes the package's container with the
/// instance's other labelled ones, on the stand's saved docker.
#[test]
fn the_stop_removes_the_package_server() {
    let (s, log) = stand();
    let out = Command::new("bash")
        .arg("scripts/stack-down.sh")
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .env("DOCKER_LOG", &log)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = read(&log);
    assert!(
        calls.contains("ps -aq --filter label=sandcastle-instance=t\n"),
        "{calls}"
    );
    assert!(calls.contains("rm -fv sandcastle-package-t\n"), "{calls}");
    assert!(!s.dir().exists());
}

/// Google Cloud: gcp-up places the package (random, made once in the
/// stand's directory) under `stand/` of the source bucket the bootstrap
/// made, and the config gives hello its media URL as `PKG_URL` with the
/// build secret, the builder's access token; gcp-down removes it with the
/// bucket.
#[test]
fn gcp_up_places_the_package_and_gcp_down_removes_it() {
    let shims = Shims::new("ya29.t");
    shims.answer("apis", APIS);
    let (code, _, err) = gcp_up(&shims, A);
    assert_eq!(code, 0, "{err}");
    let bucket = output("source_bucket");
    let object = shims
        .dir
        .path()
        .join("objects")
        .join(bucket)
        .join("stand/package.txt");
    let package = read(shims.stand("fixmate-r0", A).join("secrets/package"));
    assert!(package.len() >= 32, "{package}");
    assert_eq!(read(&object), package);

    let config = sandcastle_core::config::Config::from_yaml(&shims.submitted(A)).unwrap();
    assert_eq!(config.build_secrets["pkg_token"], "builder-access-token");
    let hello = &config.services["hello"].build;
    let url = format!(
        "https://storage.googleapis.com/storage/v1/b/{bucket}/o/stand%2Fpackage.txt?alt=media"
    );
    assert_eq!(hello.args["PKG_URL"], url);
    assert_eq!(hello.secrets, ["pkg_token"]);

    shims.answer("buckets", &format!("{bucket}\t{A}\n"));
    shims.live();
    let (code, _, err) = shims.run(A, Some("fixmate-r0"), "scripts/gcp-down.sh");
    assert_eq!(code, 0, "{err}");
    let gcloud = shims.log("gcloud");
    assert!(
        gcloud.contains(&format!(
            "storage rm --recursive --all-versions gs://{bucket} "
        )),
        "{gcloud}"
    );
    assert!(!object.exists());
}
