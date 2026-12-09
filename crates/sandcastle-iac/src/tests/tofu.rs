//! The tests of the plan of a long-lived root.

use super::*;

/// A temp dir holding the root `main.tf` and the plan's own work place.
fn root(data: &Path) -> PlanRequest {
    let dir = data.join("root");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("main.tf"),
        "terraform {\n  backend \"local\" {\n    path = \"/srv/roots/state.tfstate\"\n  }\n}\n",
    )
    .unwrap();
    PlanRequest {
        binary: "/opt/tofu-a".into(),
        iac: "tofu".into(),
        out: data.join("run/plan.out"),
        work: data.join("run/work"),
        dir,
    }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn root_plan_overrides_nothing() {
    let launcher = Arc::new(Recorder::default());
    let data = tempfile::tempdir().unwrap();
    let request = root(data.path());
    let tofu = tofu(launcher.clone(), data.path());
    let logged = tofu.plan(&request).await.unwrap();
    assert_eq!(logged.output, "tofu init ran\ntofu plan ran\n");

    let cmds = launcher.0.lock().unwrap().clone();
    let chdir = format!("-chdir={}", request.dir.display());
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
        assert!(!data_dir.starts_with(&request.dir));
        assert_eq!(cmd.env["TF_IN_AUTOMATION"], "1");
        assert!(!cmd.env.keys().any(|k| k.starts_with("TF_VAR_")));
    }
    // the lock file init wrote there, moved out of it
    assert_eq!(listing(&request.dir), ["main.tf"]);
    assert!(request.work.join(".terraform.lock.hcl").exists());

    // a root that commits its lock file keeps it as checked out
    let lock = request.dir.join(".terraform.lock.hcl");
    std::fs::write(&lock, "# committed\n").unwrap();
    tofu.plan(&request).await.unwrap();
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), "# committed\n");
    assert_eq!(listing(&request.dir), [".terraform.lock.hcl", "main.tf"]);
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
