//! The tests of the Docker adapters: the remnant check, the migration jobs
//! and the image store.

use super::*;

/// A daemon with two labelled containers created in the same second, as
/// documented: `docker ps` prints each one's full id and name;
/// `docker container inspect` prints, for each id it still has, its id and
/// its creation time to the nanosecond, and fails naming each one gone
/// (`gone`), or with `failure` for all.
#[derive(Default)]
struct Ps {
    cmds: Mutex<Vec<Cmd>>,
    gone: Option<String>,
    failure: Option<String>,
}

#[async_trait]
impl Launcher for Ps {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.cmds.lock().unwrap().push(cmd.clone());
        let (a, b) = ("a".repeat(64), "b".repeat(64));
        if cmd.args[0] == "ps" {
            return Ok(Output {
                code: Some(0),
                stdout: format!(
                    "{a} sandcastle_epic-a_demo_web\n{b} sandcastle_epic-a_demo_hello\n"
                ),
                stderr: String::new(),
            });
        }
        if let Some(failure) = &self.failure {
            return Ok(Output {
                code: Some(1),
                stdout: String::new(),
                stderr: failure.clone(),
            });
        }
        let mut out = Output {
            code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        };
        for (id, at) in [
            (a, "2026-12-07T09:00:00.050000000Z"),
            (b, "2026-12-07T09:00:00.400000000Z"),
        ] {
            if cmd.args.contains(&id) {
                if self.gone.as_ref() == Some(&id) {
                    out.code = Some(1);
                    out.stderr = format!("Error response from daemon: No such container: {id}\n");
                } else {
                    writeln!(out.stdout, "{id} {at}").unwrap();
                }
            }
        }
        Ok(out)
    }
    async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        unreachable!()
    }
}

fn remnants(ps: Ps) -> (Arc<Ps>, DockerRemnants) {
    let launcher = Arc::new(ps);
    let remnants = DockerRemnants {
        launcher: launcher.clone(),
        binary: "docker".into(),
        instance: "epic-a".into(),
    };
    (launcher, remnants)
}

#[tokio::test]
async fn the_remnant_check_lists_containers_by_both_labels_with_their_full_ids_and_times() {
    let (launcher, remnants) = remnants(Ps::default());
    let listed = remnants.containers("demo").await.unwrap();
    let at = sandcastle_core::staging::parse_rfc3339;
    let listed: Vec<_> = listed
        .iter()
        .map(|c| (&*c.id, &*c.name, c.created, c.by_instance))
        .collect();
    // the same second, told apart: what a seq's first start at 09:00:00.1 needs
    assert_eq!(
        listed,
        [
            (
                "a".repeat(64).as_str(),
                "sandcastle_epic-a_demo_web",
                at("2026-12-07T09:00:00.05Z"),
                true
            ),
            (
                "b".repeat(64).as_str(),
                "sandcastle_epic-a_demo_hello",
                at("2026-12-07T09:00:00.4Z"),
                true
            )
        ]
    );
    let cmds = launcher.cmds.lock().unwrap();
    assert_eq!(cmds[0].program, PathBuf::from("docker"));
    assert_eq!(
        cmds[0].args,
        [
            "ps",
            "--all",
            "--no-trunc",
            "--filter",
            "label=sandcastle=demo",
            "--filter",
            "label=sandcastle-instance=epic-a",
            "--format",
            "{{.ID}} {{.Names}}"
        ]
    );
    let (a, b) = ("a".repeat(64), "b".repeat(64));
    assert_eq!(
        cmds[1].args,
        [
            "container",
            "inspect",
            "--format",
            "{{.Id}} {{.Created}}",
            &a,
            &b
        ]
    );
}

#[tokio::test]
async fn a_container_gone_before_its_inspection_is_no_remnant_and_another_failure_fails() {
    let b = "b".repeat(64);
    let (_, gone) = remnants(Ps {
        gone: Some(b),
        ..Ps::default()
    });
    let listed = gone.containers("demo").await.unwrap();
    let ids: Vec<_> = listed.iter().map(|c| c.id.clone()).collect();
    assert_eq!(ids, ["a".repeat(64)]);

    let (_, down) = remnants(Ps {
        failure: Some("Cannot connect to the Docker daemon\n".into()),
        ..Ps::default()
    });
    let e = down.containers("demo").await.unwrap_err();
    assert!(e.to_string().contains("docker container inspect"), "{e}");
}

fn jobs(code: i32) -> (Arc<Scripted>, DockerJobs) {
    let launcher = Arc::new(Scripted(Mutex::default(), code));
    let jobs = DockerJobs {
        launcher: launcher.clone(),
        binary: "docker".into(),
        instance: "epic-a".into(),
    };
    (launcher, jobs)
}

#[tokio::test]
async fn a_job_is_its_labelled_container_started_and_awaited() {
    let (launcher, jobs) = jobs(0);
    let JobRun { exit, output } = jobs.run("demo", JOB).await.unwrap();
    assert_eq!(exit, Exit::Code(0));
    assert!(output.starts_with("EARLY-STDOUT\n") && output.ends_with("step\nLATE-STDERR\n"));
    let cmds = launcher.0.lock().unwrap();
    assert_eq!(cmds.len(), 3);
    assert_eq!(
        cmds[0].args,
        DockerRemnants {
            launcher: Arc::new(Ps::default()),
            binary: "docker".into(),
            instance: "epic-a".into(),
        }
        .command("demo")
        .args
    );
    assert_eq!(cmds[1].args, ["stop", "--time", "0", JOB]);
    assert_eq!(cmds[2].program, PathBuf::from("docker"));
    assert_eq!(cmds[2].args, ["start", "--attach", JOB]);
}

#[tokio::test]
async fn a_job_a_killed_execution_left_running_is_stopped_and_run_again_to_its_end() {
    let (launcher, jobs) = jobs(0);
    // The killed execution's run: its container started, never awaited.
    launcher.0.lock().unwrap().push(jobs.command(JOB));
    let JobRun { exit, output } = jobs.run("demo", JOB).await.unwrap();
    assert_eq!(exit, Exit::Code(0));
    assert!(output.starts_with("EARLY-STDOUT\n"), "{output}");
    let cmds = launcher.0.lock().unwrap();
    let verbs: Vec<_> = cmds.iter().map(|c| c.args[0].as_str()).collect();
    assert_eq!(verbs, ["start", "ps", "stop", "start"]);
    assert_eq!(cmds[2].args, ["stop", "--time", "0", JOB]);
}

#[tokio::test]
async fn a_job_that_exits_non_zero_returns_its_code_and_whole_output() {
    for code in [1, 42] {
        let (_, jobs) = jobs(code);
        let run = jobs.run("demo", JOB).await.unwrap();
        assert_eq!(run.exit, Exit::Code(code));
        assert!(run.output.starts_with("EARLY-STDOUT\n"));
        assert!(run.output.ends_with("step\nLATE-STDERR\n"));
        assert_eq!(run.output.matches("step").count(), 50);
    }
}

#[tokio::test]
async fn a_job_without_its_labelled_container_is_not_started() {
    let (launcher, jobs) = jobs(0);
    let e = jobs
        .run("demo", "sandcastle_epic-b_demo_hello_migrate")
        .await
        .unwrap_err();
    assert!(e.to_string().contains("no container"), "{e}");
    assert_eq!(launcher.0.lock().unwrap().len(), 1);
}

/// A Docker daemon's image store, as documented: `image ls` lists one
/// line per tag of the images its label filter matches; `image rm <tag>`
/// removes that tag, the image with its last one, and refuses a tag in
/// `refused`; a missing tag is "No such image".
#[derive(Default)]
struct Daemon {
    cmds: std::sync::Mutex<Vec<Cmd>>,
    /// ID, instance label, tags.
    images: std::sync::Mutex<Vec<(String, String, Vec<String>)>>,
    refused: std::sync::Mutex<BTreeSet<String>>,
}

#[async_trait]
impl Launcher for Daemon {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.cmds.lock().unwrap().push(cmd.clone());
        let args: Vec<_> = cmd.args.iter().map(String::as_str).collect();
        let mut images = self.images.lock().unwrap();
        let (code, stdout, stderr) = match args[..] {
            [
                "image",
                "ls",
                "--no-trunc",
                "--filter",
                filter,
                "--format",
                "{{.ID}} {{.Repository}}:{{.Tag}}",
            ] => {
                let mut out = String::new();
                for (id, instance, tags) in images.iter() {
                    if filter != format!("label=sandcastle-instance={instance}") {
                        continue;
                    }
                    for tag in tags {
                        writeln!(out, "{id} {tag}").unwrap();
                    }
                    if tags.is_empty() {
                        writeln!(out, "{id} <none>:<none>").unwrap();
                    }
                }
                (0, out, String::new())
            }
            ["image", "rm", tag] => {
                assert!(!tag.starts_with("sha256:"), "removed by ID: {tag}");
                let found = images
                    .iter()
                    .position(|(_, _, tags)| tags.iter().any(|t| t == tag));
                match found {
                    None => (
                        1,
                        String::new(),
                        format!("Error response from daemon: No such image: {tag}\n"),
                    ),
                    Some(_) if self.refused.lock().unwrap().contains(tag) => (
                        1,
                        String::new(),
                        format!(
                            "Error response from daemon: conflict: unable to remove repository reference \"{tag}\" (must force)\n"
                        ),
                    ),
                    Some(i) => {
                        images[i].2.retain(|t| t != tag);
                        if images[i].2.is_empty() {
                            images.remove(i);
                        }
                        (0, format!("Untagged: {tag}\n"), String::new())
                    }
                }
            }
            _ => panic!("not a documented use of the image store: {args:?}"),
        };
        drop(images);
        Ok(Output {
            code: Some(code),
            stdout,
            stderr,
        })
    }
    async fn spawn(&self, _: &Cmd, _: &std::path::Path) -> anyhow::Result<String> {
        unreachable!()
    }
}

#[tokio::test]
async fn the_image_store_lists_this_instances_images_and_untags_only_the_tags_asked() {
    let issued = |a: &str| format!("sandcastle/epic-a-i/build:{a}");
    let daemon = Arc::new(Daemon::default());
    *daemon.images.lock().unwrap() = vec![
        (
            "sha256:aa".into(),
            "epic-a".into(),
            vec![issued("1"), issued("mine")],
        ),
        ("sha256:bb".into(), "epic-a".into(), vec![issued("2")]),
        (
            "sha256:cc".into(),
            "epic-b".into(),
            vec!["sandcastle/epic-b-i/build:3".into()],
        ),
        ("sha256:dd".into(), "epic-a".into(), vec![]),
        ("sha256:ee".into(), "epic-a".into(), vec![issued("5")]),
    ];
    daemon.refused.lock().unwrap().insert(issued("2"));
    let images = DockerImages {
        launcher: daemon.clone(),
        binary: "docker".into(),
        instance: "epic-a".into(),
    };
    let listed = images.list().await.unwrap();
    let ids: Vec<_> = listed.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["sha256:aa", "sha256:bb", "sha256:dd", "sha256:ee"]);
    assert_eq!(listed[0].tags, [issued("1"), issued("mine")]);
    assert_eq!(listed[2].tags, Vec::<String>::new());

    // The issued tag goes, the hand tag in the same repository stays.
    assert!(images.untag(&issued("1")).await.unwrap());
    // A refusal is that image's error; the next untag goes on.
    let e = images.untag(&issued("2")).await.unwrap_err();
    assert!(e.to_string().contains("docker image rm failed"), "{e}");
    assert!(images.untag(&issued("5")).await.unwrap());
    // A tag already gone is no error.
    assert!(!images.untag(&issued("5")).await.unwrap());

    let listed = images.list().await.unwrap();
    let left: Vec<_> = listed
        .iter()
        .map(|i| (i.id.as_str(), i.tags.clone()))
        .collect();
    assert_eq!(
        left,
        [
            ("sha256:aa", vec![issued("mine")]),
            ("sha256:bb", vec![issued("2")]),
            ("sha256:dd", vec![])
        ]
    );
    let cmds = daemon.cmds.lock().unwrap();
    let removals: Vec<_> = cmds.iter().filter(|c| c.args[1] == "rm").collect();
    assert_eq!(removals.len(), 4);
    for cmd in removals {
        assert_eq!(cmd.program, PathBuf::from("docker"));
        assert_eq!(
            cmd.args.len(),
            3,
            "by one tag, never forced: {:?}",
            cmd.args
        );
    }
    assert_eq!(cmds[1].args, ["image", "rm", &issued("1")]);
}
