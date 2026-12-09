//! The tests of the image builder `buildx`: its argv, its output and its
//! asset builds.

use super::*;

/// The whole output a build's log holds: buildx's is never a link.
fn output(log: BuildLog) -> String {
    match log {
        BuildLog::Output(output) => output,
        BuildLog::Link(link) => panic!("buildx links its log: {link}"),
    }
}

#[tokio::test]
async fn a_failed_build_returns_its_whole_output_stdout_then_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let request = request(dir.path());
    for code in [0, 1] {
        let launcher = Arc::new(Scripted(Mutex::default(), code));
        let buildx = Buildx {
            launcher: launcher.clone(),
            binary: "buildx".into(),
            docker: "docker".into(),
            instance: "epic-a".into(),
            secrets: Arc::new(sandcastle_core::providers::NoSecrets),
        };
        std::fs::write(Buildx::iidfile(&request), format!("{IMAGE}\n")).unwrap();
        let output = match buildx.build(&request).await {
            Ok((digest, log)) => {
                assert_eq!(digest, IMAGE);
                output(log)
            }
            Err(e) => {
                let failed = e.downcast_ref::<ToolFailed>().unwrap();
                assert_eq!(failed.message, "buildx build failed");
                failed.output.clone()
            }
        };
        assert!(output.starts_with("EARLY-STDOUT\n"), "{output}");
        assert!(output.ends_with("LATE-STDERR\n"));
        assert_eq!(output.matches("step").count(), 50);
    }
}

const SHA: &str = "3f9c2a6d0e1b4c5f8a7d6e5c4b3a29180716f5e4";

/// Records each command; a build writes [`IMAGE`] to its `--iidfile`,
/// `docker image inspect` answers the image of the tags in `images`
/// (else Docker's "No such image"), `buildx version` its version line.
#[derive(Default)]
struct Recording {
    cmds: std::sync::Mutex<Vec<Cmd>>,
    images: std::sync::Mutex<BTreeMap<String, String>>,
}

#[async_trait]
impl Launcher for Recording {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.cmds.lock().unwrap().push(cmd.clone());
        let ok = |stdout: String| Output {
            code: Some(0),
            stdout,
            stderr: String::new(),
        };
        Ok(match cmd.args[0].as_str() {
            "build" => {
                write_iidfile(cmd);
                ok("#1 [internal] load build definition\n#5 DONE 0.1s\n".into())
            }
            "version" => ok("github.com/docker/buildx v0.39.1 4a5ba2a\n".into()),
            "image" => {
                let tag = cmd.args.last().unwrap();
                self.images.lock().unwrap().get(tag).map_or_else(
                    || Output {
                        code: Some(1),
                        stdout: "\n".into(),
                        stderr: format!("Error response from daemon: No such image: {tag}\n"),
                    },
                    |id| ok(format!("{id}\n")),
                )
            }
            other => unreachable!("{other}"),
        })
    }
    async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        unreachable!()
    }
}

#[tokio::test]
async fn buildx_builds_by_attempt_tag_with_the_configured_inputs_and_nothing_of_a_staging() {
    let launcher = Arc::new(Recording::default());
    let buildx = Buildx {
        launcher: launcher.clone(),
        binary: "/tools/buildx".into(),
        docker: "/tools/docker".into(),
        instance: "epic-a".into(),
        secrets: Arc::new(sandcastle_core::providers::NoSecrets),
    };
    // An execution of staging `demo` at seq 7 fetched the context into
    // its run's directory: the command names no staging all the same.
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("work/demo/7/run");
    let request = BuildRequest {
        dockerfile: "docker/App.Dockerfile".into(),
        target: Some("runtime".into()),
        args: BTreeMap::from([
            ("PUBLIC_URL".into(), "https://demo.staging.test".into()),
            ("MODE".into(), "staging".into()),
        ]),
        ..request(&run)
    };
    let (digest, log) = buildx.build(&request).await.unwrap();
    // the digest is the image ID buildx reported, never a tag's
    assert_eq!(digest, IMAGE);
    assert!(output(log).contains("#5 DONE"));
    let context = request.context.display().to_string();
    let iidfile = run.join("src/0123456789abcdef0123456789abcdef.iid");
    let cmd = launcher.cmds.lock().unwrap()[0].clone();
    assert_eq!(cmd.program, PathBuf::from("/tools/buildx"));
    assert_eq!(
        cmd.args,
        [
            "build",
            "--load",
            "--tag",
            "sandcastle/epic-a-i/build:0123456789abcdef0123456789abcdef",
            "--label",
            "sandcastle-instance=epic-a",
            "--iidfile",
            iidfile.to_str().unwrap(),
            "--file",
            &format!("{context}/docker/App.Dockerfile"),
            "--target",
            "runtime",
            "--build-arg",
            "MODE=staging",
            "--build-arg",
            "PUBLIC_URL=https://demo.staging.test",
            &context,
        ]
    );
    // nothing of the staging in its tag, its labels or its arguments
    // other than the context's path
    let named: Vec<_> = cmd.args.iter().filter(|a| a.contains("demo/7")).collect();
    assert_eq!(
        named,
        [
            &iidfile.display().to_string(),
            &format!("{context}/docker/App.Dockerfile"),
            &context
        ]
    );
    assert!(cmd.args.iter().all(|a| !a.contains(SHA)));
    assert!(cmd.env.is_empty());

    // An attempt is found by its tag: finished (its image ID, no
    // output: the daemon keeps none) or absent.
    let tag = buildx.tag("0123456789abcdef0123456789abcdef");
    launcher
        .images
        .lock()
        .unwrap()
        .insert(tag.clone(), IMAGE.into());
    assert_eq!(
        buildx
            .find("0123456789abcdef0123456789abcdef")
            .await
            .unwrap(),
        Attempt::Finished {
            digest: IMAGE.into(),
            log: None
        }
    );
    assert_eq!(buildx.find("ffff").await.unwrap(), Attempt::Absent);
    assert_eq!(
        buildx.version().await.unwrap(),
        "github.com/docker/buildx v0.39.1 4a5ba2a"
    );
    let cmds = launcher.cmds.lock().unwrap();
    assert_eq!(cmds[1].program, PathBuf::from("/tools/docker"));
    assert_eq!(
        cmds[1].args,
        ["image", "inspect", "--format", "{{.Id}}", &tag]
    );
    assert_eq!(cmds[3].program, PathBuf::from("/tools/buildx"));
    assert_eq!(cmds[3].args, ["version"]);

    // An instance ending in `-` still gives a valid tag.
    let buildx = Buildx {
        instance: "review-".into(),
        ..buildx
    };
    let tag = buildx.tag("ab12");
    assert_eq!(tag, "sandcastle/review--i/build:ab12");
    let path = tag.split(':').next().unwrap();
    assert!(
        path.split('/')
            .all(|c| c.ends_with(|c: char| c.is_ascii_alphanumeric())),
        "{tag}"
    );
}

#[tokio::test]
async fn an_asset_build_exports_its_target_stage_into_a_directory_and_makes_no_image() {
    let launcher = Arc::new(Recording::default());
    let buildx = Buildx {
        launcher: launcher.clone(),
        binary: "/tools/buildx".into(),
        docker: "/tools/docker".into(),
        instance: "epic-a".into(),
        secrets: Arc::new(sandcastle_core::providers::NoSecrets),
    };
    let dir = tempfile::tempdir().unwrap();
    let run = dir.path().join("work/demo/7/run");
    let request = BuildRequest {
        target: Some("assets".into()),
        args: BTreeMap::from([("STAGING".into(), "demo".into())]),
        output: sandcastle_core::config::Output::Assets,
        ..request(&run)
    };
    let (dir, log) = buildx.build(&request).await.unwrap();
    // the files are in the attempt's own directory, beside the context
    let exported = run.join("src/0123456789abcdef0123456789abcdef.assets");
    assert_eq!(dir, exported.display().to_string());
    assert!(output(log).contains("#5 DONE"));
    let context = request.context.display().to_string();
    let cmd = launcher.cmds.lock().unwrap()[0].clone();
    assert_eq!(cmd.program, PathBuf::from("/tools/buildx"));
    // no --load, tag, label or iidfile: no image is made
    assert_eq!(
        cmd.args,
        [
            "build",
            "--output",
            &format!("type=local,dest={}", exported.display()),
            "--file",
            &format!("{context}/Dockerfile"),
            "--target",
            "assets",
            "--build-arg",
            "STAGING=demo",
            &context,
        ]
    );
}

#[tokio::test]
async fn a_find_fails_when_docker_does_not_answer() {
    let buildx = Buildx {
        launcher: Arc::new(Scripted(Mutex::default(), 1)),
        binary: "buildx".into(),
        docker: "docker".into(),
        instance: "epic-a".into(),
        secrets: Arc::new(sandcastle_core::providers::NoSecrets),
    };
    let e = buildx.find("ab12").await.unwrap_err();
    assert!(e.to_string().contains("docker image inspect failed"), "{e}");
}
