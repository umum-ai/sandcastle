//! The tests of the plan of a long-lived root.

use super::*;

/// A checkout holding the root `roots/a`, which calls the module
/// `modules/net` by a relative path and commits no lock file, and the
/// plan's own work place outside it.
fn root(data: &Path) -> PlanRequest {
    let tree = data.join("checkout");
    let dir = tree.join("roots/a");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(tree.join("modules/net")).unwrap();
    std::fs::write(tree.join("modules/net/main.tf"), "# a module\n").unwrap();
    std::fs::write(
        dir.join("main.tf"),
        "terraform {\n  backend \"local\" {\n    path = \"/srv/roots/state.tfstate\"\n  }\n}\n\
         module \"net\" {\n  source = \"../../modules/net\"\n}\n",
    )
    .unwrap();
    PlanRequest {
        repo: "acme/platform".into(),
        root: "net".into(),
        binary: "/opt/tofu-a".into(),
        iac: "tofu".into(),
        out: data.join("run/plan.out"),
        lock: data.join("run/plan.lock"),
        work: data.join("run/work"),
        tree,
        dir,
    }
}

/// Files, each its path and its content.
type Files = Vec<(String, String)>;

/// Every file under `dir`, relative to it, with its content.
fn files(dir: &Path) -> Files {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                todo.push(path);
            } else {
                let relative = path.strip_prefix(dir).unwrap().display().to_string();
                found.push((relative, std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

/// The [`Recorder`], and after each command it ran: the checkout's files
/// as the command left them, and whether the module the root calls is
/// where its relative path points from the command's working directory.
struct Watched {
    inner: Recorder,
    tree: PathBuf,
    seen: Mutex<Vec<(Files, bool)>>,
}

#[async_trait]
impl Launcher for Watched {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let output = self.inner.run(cmd).await;
        let chdir = Path::new(cmd.args[0].strip_prefix("-chdir=").unwrap());
        let module = chdir.join("../../modules/net/main.tf").exists();
        self.seen.lock().unwrap().push((files(&self.tree), module));
        output
    }

    async fn spawn(&self, _: &Cmd, _: &Path) -> anyhow::Result<String> {
        unreachable!("tofu runs to its end")
    }
}

#[tokio::test]
async fn root_plan_overrides_nothing() {
    let data = tempfile::tempdir().unwrap();
    let request = root(data.path());
    let checked_out = files(&request.tree);
    let launcher = Arc::new(Watched {
        inner: Recorder::default(),
        tree: request.tree.clone(),
        seen: Mutex::default(),
    });
    let tofu = Tofu {
        launcher: launcher.clone(),
        ..tofu(Arc::default(), data.path())
    };
    // init writes the lock file in its working directory, plan reads it there
    let logged = tofu.plan(&request).await.unwrap();
    assert_eq!(logged.output, "tofu init ran\ntofu plan ran\n");

    let cmds = launcher.inner.0.lock().unwrap().clone();
    let copy = request.work.join("tree/roots/a");
    let chdir = format!("-chdir={}", copy.display());
    let out = format!("-out={}", request.out.display());
    let args: Vec<_> = cmds.iter().map(|c| c.args.clone()).collect();
    assert_eq!(
        args,
        [
            vec![
                chdir.clone(),
                "init".into(),
                "-input=false".into(),
                "-no-color".into()
            ],
            vec![
                chdir,
                "plan".into(),
                "-input=false".into(),
                "-no-color".into(),
                out
            ],
        ]
    );
    for arg in args.iter().flatten() {
        for banned in ["-backend-config", "-state=", "-lock=false", "force-unlock"] {
            assert!(!arg.contains(banned), "{arg}");
        }
    }
    for cmd in &cmds {
        let data_dir = Path::new(&cmd.env["TF_DATA_DIR"]);
        assert_eq!(data_dir, request.work.join("data"));
        assert!(!data_dir.starts_with(&request.tree));
        assert_eq!(cmd.env["TF_IN_AUTOMATION"], "1");
        assert!(!cmd.env.keys().any(|k| k.starts_with("TF_VAR_")));
    }
    // the checkout as checked out while each command ran, the module
    // reachable from the copy by the root's own relative path
    let seen = launcher.seen.lock().unwrap().clone();
    assert_eq!(
        seen,
        [(checked_out.clone(), true), (checked_out.clone(), true)]
    );
    // the root's own code, backend included, is what the tool read
    let read = std::fs::read_to_string(copy.join("main.tf")).unwrap();
    assert_eq!(read, checked_out[1].1);
    assert!(copy.join(".terraform.lock.hcl").exists());

    // a root that commits its lock file: the checkout keeps it as it is,
    // and a second plan starts from a fresh copy
    let lock = request.dir.join(".terraform.lock.hcl");
    std::fs::write(&lock, "# committed\n").unwrap();
    let checked_out = files(&request.tree);
    tofu.plan(&request).await.unwrap();
    assert_eq!(files(&request.tree), checked_out);
    let seen = launcher.seen.lock().unwrap().clone();
    assert!(seen[2..].iter().all(|s| *s == (checked_out.clone(), true)));
}

#[tokio::test]
async fn a_failing_root_plan_carries_both_outputs() {
    let launcher = Arc::new(Recorder(Mutex::default(), Some("plan"), None));
    let data = tempfile::tempdir().unwrap();
    let request = root(data.path());
    let err = tofu(launcher, data.path())
        .plan(&request)
        .await
        .unwrap_err();
    let failed = err.downcast_ref::<ToolFailed>().unwrap();
    assert_eq!(failed.message, "tofu plan failed");
    assert!(failed.output.starts_with("tofu init ran\n"));
    assert!(
        failed
            .output
            .contains("Error: container exited immediately")
    );
}

/// Whether the run still holds its lease, right before the apply.
struct Leads(bool);

#[async_trait]
impl StillLeads for Leads {
    async fn leads(&self) -> anyhow::Result<bool> {
        Ok(self.0)
    }
}

#[tokio::test]
async fn root_apply_applies_the_saved_plan_with_its_lock_file() {
    let data = tempfile::tempdir().unwrap();
    let request = root(data.path());
    let launcher = Arc::new(Watched {
        inner: Recorder::default(),
        tree: request.tree.clone(),
        seen: Mutex::default(),
    });
    let tofu = Tofu {
        launcher: launcher.clone(),
        ..tofu(Arc::default(), data.path())
    };
    // the plan keeps the lock file its init wrote beside the plan
    tofu.plan(&request).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(&request.lock).unwrap(),
        "# the providers' locks\n"
    );
    // its apply, in a fresh copy: the saved lock file in place, as it is
    std::fs::write(&request.lock, "# the plan's providers\n").unwrap();
    std::fs::write(&request.out, "the saved plan").unwrap();
    let checked_out = files(&request.tree);
    launcher.inner.0.lock().unwrap().clear();
    let logged = tofu.apply_plan(&request, &Leads(true)).await.unwrap();
    let logged = logged.unwrap();
    assert_eq!(logged.output, "tofu init ran\ntofu apply ran\n");
    let copy = request.work.join("tree/roots/a");
    let chdir = format!("-chdir={}", copy.display());
    let cmds = launcher.inner.0.lock().unwrap().clone();
    let args: Vec<_> = cmds.iter().map(|c| c.args.clone()).collect();
    assert_eq!(
        args,
        [
            vec![
                chdir.clone(),
                "init".into(),
                "-input=false".into(),
                "-no-color".into(),
                "-lockfile=readonly".into()
            ],
            vec![
                chdir,
                "apply".into(),
                "-input=false".into(),
                "-no-color".into(),
                request.out.display().to_string()
            ],
        ]
    );
    for arg in args.iter().flatten() {
        for banned in [
            "-backend-config",
            "-state=",
            "-lock=false",
            "force-unlock",
            "-out=",
            "-auto-approve",
        ] {
            assert!(!arg.contains(banned), "{arg}");
        }
    }
    assert!(!args.iter().any(|a| a[1] == "plan"), "{args:?}");
    for cmd in &cmds {
        assert!(!cmd.env.keys().any(|k| k.starts_with("TF_VAR_")));
    }
    assert_eq!(
        std::fs::read_to_string(copy.join(".terraform.lock.hcl")).unwrap(),
        "# the plan's providers\n"
    );
    // no override file next to the root's code, and the checkout untouched
    let mut copied: Vec<String> = std::fs::read_dir(&copy)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    copied.sort();
    assert_eq!(copied, [".terraform.lock.hcl", "main.tf"]);
    assert_eq!(files(&request.tree), checked_out);
    // a run that lost its lease while `init` ran applies nothing
    launcher.inner.0.lock().unwrap().clear();
    let stopped = tofu.apply_plan(&request, &Leads(false)).await.unwrap();
    assert!(stopped.is_none());
    let cmds = launcher.inner.0.lock().unwrap().clone();
    assert!(cmds.iter().all(|c| c.args[1] == "init"), "{cmds:?}");
}

/// `init` succeeds; `plan` exits with the code given.
struct Exits(Option<i32>, Mutex<Vec<Cmd>>);

#[async_trait]
impl Launcher for Exits {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        self.1.lock().unwrap().push(cmd.clone());
        let verb = cmd.args[1].clone();
        Ok(Output {
            code: if verb == "plan" { self.0 } else { Some(0) },
            stdout: format!("tofu {verb} ran\n"),
            stderr: String::new(),
        })
    }

    async fn spawn(&self, _: &Cmd, _: &Path) -> anyhow::Result<String> {
        unreachable!("tofu runs to its end")
    }
}

#[tokio::test]
async fn a_drift_plans_exit_code_tells_its_changes() {
    for (code, changes) in [
        (Some(0), Some(false)),
        (Some(2), Some(true)),
        (Some(1), None),
        (None, None),
    ] {
        let data = tempfile::tempdir().unwrap();
        let request = root(data.path());
        let launcher = Arc::new(Exits(code, Mutex::default()));
        let tofu = Tofu {
            launcher: launcher.clone(),
            ..tofu(Arc::default(), data.path())
        };
        let drift = tofu.drift(&request).await;
        assert_eq!(drift.as_ref().ok().map(|d| d.value), changes, "{code:?}");
        match drift {
            Ok(d) => assert_eq!(d.output, "tofu init ran\ntofu plan ran\n"),
            Err(e) => {
                let failed = e.downcast_ref::<ToolFailed>().unwrap();
                assert!(failed.output.ends_with("tofu plan ran\n"));
            }
        }
        let plan = launcher.1.lock().unwrap()[1].args[1..].to_vec();
        assert_eq!(
            plan,
            [
                "plan",
                "-input=false",
                "-no-color",
                "-lock=false",
                "-detailed-exitcode"
            ]
        );
        assert!(!request.out.exists(), "no plan is saved");
    }
}
