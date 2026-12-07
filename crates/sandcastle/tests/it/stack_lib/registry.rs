//! The stand's registry: the printed `registry` commands, `registry_up` and
//! its removal by `stack-down`.

use super::*;

/// A registry double serving the OCI Distribution API's `GET
/// /v2/<name>/manifests/<digest>`: 200 with the manifest for the one it
/// holds, 404 for any other. Answers `n` requests, recording each request
/// line, then ends.
fn registry_double(holds: &'static str, n: usize) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..n {
            let (mut conn, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(conn.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            let first = first.trim_end().to_owned();
            let path = format!("GET /v2/{holds} HTTP/1.1").replace('@', "/manifests/");
            let (status, body) = if first == path {
                (
                    "200 OK",
                    r#"{"mediaType":"application/vnd.oci.image.manifest.v1+json"}"#,
                )
            } else {
                (
                    "404 Not Found",
                    r#"{"errors":[{"code":"MANIFEST_UNKNOWN"}]}"#,
                )
            };
            write!(
                conn,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            seen.push(first);
        }
        seen
    });
    (port, served)
}

/// `SANDCASTLE_REGISTRY_GET`, copied as printed and run from another directory
/// with a bare environment, asks the stand's registry for the manifest of the
/// full reference an event names (the registry's address, the repository and
/// the digest): it prints the manifest and succeeds when the registry has it,
/// fails naming the status when not, and refuses a reference that is not one.
#[test]
fn the_printed_registry_get_asks_the_stands_registry_for_a_reference() {
    const DIGEST: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let held: &'static str = Box::leak(format!("sandcastle/assets@{DIGEST}").into_boxed_str());
    let (port, served) = registry_double(held, 2);
    let s = Stand::new();
    let registry = format!("127.0.0.1:{port}");
    let (code, _, err) = s.lib(&format!(
        r#"stack_env 4242 http://127.0.0.1:1 tok {registry} >"$STACK_DIR/stack.env""#
    ));
    assert_eq!(code, 0, "{err}");
    let env = std::fs::read_to_string(s.dir().join("stack.env")).unwrap();
    let copied = env
        .lines()
        .find_map(|l| l.strip_prefix("SANDCASTLE_REGISTRY_GET="))
        .unwrap()
        .to_owned();
    let run = |reference: &str| {
        let out = Command::new("sh")
            .args(["-c", &format!("{copied} {reference}")])
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    };

    let (code, out, err) = run(&format!("{registry}/{held}"));
    assert_eq!(code, 0, "{err}");
    // the manifest's bytes exactly, so that they hash to the digest asked for
    assert_eq!(
        out,
        r#"{"mediaType":"application/vnd.oci.image.manifest.v1+json"}"#
    );
    let other = format!("{registry}/sandcastle/assets@sha256:{}", "b".repeat(64));
    let (code, _, err) = run(&other);
    assert_eq!(code, 1);
    assert!(err.contains("404"), "{err}");
    assert_eq!(
        served.join().unwrap(),
        [
            format!("GET /v2/sandcastle/assets/manifests/{DIGEST} HTTP/1.1"),
            format!(
                "GET /v2/sandcastle/assets/manifests/sha256:{} HTTP/1.1",
                "b".repeat(64)
            ),
        ]
    );
    for bad in [
        "",
        "sandcastle/assets@sha256:{DIGEST} extra",
        "sandcastle/assets",
        "sandcastle/assets:latest",
        "x@sha256:abc",
    ] {
        let bad = bad.replace("sha256:{DIGEST}", DIGEST);
        assert_eq!(run(&bad).0, 2, "{bad}");
    }
}

/// `registry_up` handles the registry's container with the docker the stand
/// saved (bin/tools), never the caller's, and stops at the first docker
/// command that fails: a failed volume create runs no container (docker would
/// make an unlabelled volume for it), a failed run fails the start.
#[test]
fn registry_up_uses_the_saved_docker_and_stops_at_its_first_failure() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let fake = |dir: &std::path::Path, script: &str| {
        std::fs::create_dir_all(dir).unwrap();
        let docker = dir.join("docker");
        std::fs::write(&docker, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let saved = s.state.path().join("saved");
    let caller = s.state.path().join("caller");
    let log = s.state.path().join("docker.log");
    // no container yet; the daemon picks port 5555
    fake(
        &saved,
        r#"echo "$*" >>"$DOCKER_LOG"
[[ "$*" != "$FAIL"* ]] || exit 1
case "$1" in inspect) exit 1 ;; create) echo gate-id ;; port) echo 127.0.0.1:5555 ;; esac"#,
    );
    fake(&caller, r#"echo "caller $*" >>"$DOCKER_LOG"; exit 1"#);
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        saved.display()
    ));
    assert_eq!(code, 0, "{err}");
    let up = |fail: &str| {
        let _ = std::fs::remove_file(&log);
        let (code, out, _) = s.lib(&format!(
            r#"export PATH={}:"$PATH" DOCKER_LOG={} FAIL={fail:?}; registry_up"#,
            caller.display(),
            log.display()
        ));
        let calls = std::fs::read_to_string(&log).unwrap_or_default();
        let calls: Vec<String> = calls
            .lines()
            .map(|l| l.split(' ').take(2).collect::<Vec<_>>().join(" "))
            .collect();
        (code, out, calls)
    };

    let (code, out, calls) = up("none");
    assert_eq!((code, out.as_str()), (0, "5555"));
    assert_eq!(
        calls,
        [
            "inspect -f",
            // decided again and started under the registry gate, released after
            "create --name",
            "inspect -f",
            "volume create",
            "run -d",
            "port sandcastle-registry-t",
            "rm -f",
            "run -d",
            "rm -v",
            "port sandcastle-registry-t"
        ]
    );
    let (code, _, calls) = up("volume create");
    assert_ne!(code, 0);
    assert_eq!(
        calls,
        [
            "inspect -f",
            "create --name",
            "inspect -f",
            "volume create",
            "rm -v"
        ]
    );
    let (code, _, calls) = up("run");
    assert_ne!(code, 0);
    assert_eq!(
        calls,
        [
            "inspect -f",
            "create --name",
            "inspect -f",
            "volume create",
            "run -d",
            "rm -v"
        ]
    );
}

/// The printed registry-blob reads the registry's volume through the saved
/// docker, read-only, with its own probe (run here by the docker double on a
/// directory standing for the volume): stored with its bytes (0), not stored
/// only for a confirmed missing file (1), a malformed digest (2), a volume
/// that could not be read or a lookup that failed otherwise (3).
#[test]
fn the_printed_registry_blob_tells_whether_the_storage_holds_a_digest() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let bin = s.state.path().join("fake");
    let volume = s.state.path().join("volume");
    std::fs::create_dir_all(&bin).unwrap();
    // docker run ... --entrypoint sh <image> -c <probe> sh <path>: the probe
    // runs with the path under the volume's directory
    std::fs::write(
        bin.join("docker"),
        r#"#!/usr/bin/env bash
echo "$*" >>"$DOCKER_LOG"
[[ -z "$BROKEN" ]] || exit 1
exec sh -c "${@: -3:1}" sh "$VOLUME${@: -1}"
"#,
    )
    .unwrap();
    std::fs::set_permissions(bin.join("docker"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let blobs = volume.join("var/lib/registry/docker/registry/v2/blobs/sha256");
    let hex = |p: &str| format!("{p}{}", "0".repeat(62));
    // ab…: 42 bytes; ee…: empty; cd…: none; ef: a file where a directory is
    for (p, size) in [("ab", 42), ("ee", 0)] {
        std::fs::create_dir_all(blobs.join(p).join(hex(p))).unwrap();
        std::fs::write(blobs.join(p).join(hex(p)).join("data"), vec![0; size]).unwrap();
    }
    std::fs::write(blobs.join("ef"), "").unwrap();
    let log = s.state.path().join("docker.log");
    let (code, _, err) = s.lib(&format!(
        r#"export PATH={}:"$PATH"; stack_scripts"#,
        bin.display()
    ));
    assert_eq!(code, 0, "{err}");
    let blob = |arg: &str, broken: &str| {
        let out = Command::new(s.dir().join("registry-blob"))
            .arg(arg)
            .env("DOCKER_LOG", &log)
            .env("BROKEN", broken)
            .env("VOLUME", &volume)
            .output()
            .unwrap();
        (
            out.status.code().unwrap(),
            String::from_utf8(out.stdout).unwrap(),
        )
    };
    let d = |p: &str| format!("sha256:{}", hex(p));
    assert_eq!(blob(&d("ab"), ""), (0, format!("{} stored 42\n", d("ab"))));
    assert_eq!(blob(&d("ee"), ""), (0, format!("{} stored 0\n", d("ee"))));
    assert_eq!(blob(&d("cd"), ""), (1, format!("{} not stored\n", d("cd"))));
    assert_eq!(blob(&d("ef"), ""), (3, String::new()));
    assert_eq!(blob("sha256:zz", "").0, 2);
    assert_eq!(blob(&d("ab"), "1").0, 3);
    let calls = std::fs::read_to_string(&log).unwrap();
    assert!(
        calls.lines().all(|l| l.starts_with(
            "run --rm --label sandcastle-instance=t --volumes-from sandcastle-registry-t:ro "
        )),
        "{calls}"
    );
}

/// stack-down removes the instance's labelled containers and volumes (the
/// registry's among them) on the daemon the stand saved (bin/tools), even
/// when the caller's docker reaches another daemon that holds none of them,
/// and when `docker context use` has since made another context current.
#[test]
fn stack_down_removes_the_registry_through_the_saved_docker() {
    use std::os::unix::fs::PermissionsExt;
    let s = Stand::new();
    let fake = |dir: &std::path::Path, script: &str| {
        std::fs::create_dir_all(dir).unwrap();
        let docker = dir.join("docker");
        std::fs::write(&docker, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let saved = s.state.path().join("saved");
    let caller = s.state.path().join("caller");
    let log = s.state.path().join("docker.log");
    // as docker does, DOCKER_CONTEXT or else the config's current context;
    // only the context `stand` holds the instance's objects
    fake(
        &saved,
        r#"ctx="${DOCKER_CONTEXT:-$(sed -n 's/.*"currentContext":"\([^"]*\)".*/\1/p' "$DOCKER_CONFIG/config.json")}"
[[ "$1 $2" != "context show" ]] || { echo "$ctx"; exit; }
echo "$ctx $*" >>"$DOCKER_LOG"
[[ "$ctx" == stand ]] || exit 0
case "$1 $2" in "ps -aq") printf '%s\n' registry-id gate-id collector-id ;; "volume ls") echo sandcastle-registry-t ;; esac"#,
    );
    // reachable, and holding nothing of the instance
    fake(&caller, r#"echo "caller $*" >>"$DOCKER_LOG""#);
    let conf = s.state.path().join("docker-conf");
    std::fs::create_dir_all(&conf).unwrap();
    let current = |ctx: &str| {
        std::fs::write(
            conf.join("config.json"),
            format!(r#"{{"currentContext":"{ctx}"}}"#),
        )
        .unwrap();
    };
    current("stand");
    let (code, _, err) = s.lib(&format!(
        r#"unset DOCKER_HOST DOCKER_CONTEXT; export PATH={}:"$PATH" DOCKER_CONFIG={}; stack_scripts"#,
        saved.display(),
        conf.display()
    ));
    assert_eq!(code, 0, "{err}");
    // `docker context use other` after the stand was made
    current("other");

    let out = Command::new("bash")
        .arg("scripts/stack-down.sh")
        .current_dir(ROOT)
        .env("XDG_STATE_HOME", s.state.path())
        .env("EPIC_ID", "t")
        .env("DOCKER_LOG", &log)
        .env(
            "PATH",
            format!("{}:{}", caller.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let calls = std::fs::read_to_string(&log).unwrap();
    let calls: Vec<&str> = calls.lines().collect();
    let label = "label=sandcastle-instance=t";
    assert_eq!(
        calls,
        [
            "stand info".to_owned(),
            format!("stand ps -aq --filter {label}"),
            // the registry, the registry gate and a collector, all labelled
            // with the instance
            "stand rm -fv registry-id gate-id collector-id".to_owned(),
            format!("stand images -q --filter {label}"),
            format!("stand volume ls -q --filter {label}"),
            "stand volume rm -f sandcastle-registry-t".to_owned(),
            format!("stand network ls -q --filter {label}"),
        ]
    );
    assert!(!s.dir().exists());
}
