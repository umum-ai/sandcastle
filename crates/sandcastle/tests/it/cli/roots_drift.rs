//! The drift plan with the CLI (the CLI's part of `roots::drift_plan` of the
//! server's scenarios): `sandcastle drift-plan` starts one now, and with a
//! run and a root prints that root's output, as REST answers both.

use super::*;

use common::{root_plans::FakePlans, roots_world::RootsWorld};

#[tokio::test]
async fn the_command_plans_now_and_reads_an_output() {
    let w = RootsWorld::new(&[], false).await;
    let plans = FakePlans::new();
    plans.drifted.lock().unwrap().push("roots/network".into());
    let dir = tempfile::tempdir().unwrap();
    let env = |user: usize| {
        BTreeMap::from([
            ("SANDCASTLE_URL".to_owned(), w.url.clone()),
            (TOKEN_DIR.to_owned(), dir.path().display().to_string()),
            ("SANDCASTLE_TOKEN".to_owned(), w.token(user)),
        ])
    };
    let started = cli(&w.h, env(0), "", &["drift-plan"]).await.yaml();
    assert_eq!(started["running"], json!(false), "{started}");
    let start = w.h.executor.drifts.lock().unwrap()[0].clone();
    assert_eq!(started["run"], json!(start.run));
    let run = w.f.drift_run(&w.h, &start, &plans);
    assert!(run.run(&start.run).await.unwrap());
    let read = ["drift-plan", &start.run, "network"];
    let output = cli(&w.h, env(0), "", &read).await.yaml();
    assert_eq!(output["state"], json!("drifted"), "{output}");
    assert!(
        output["output"].as_str().unwrap().contains("1 to change"),
        "{output}"
    );
    // demo-outsider is outside `allow`
    let refused = cli(&w.h, env(1), "", &read).await;
    assert_eq!(refused.code, 1, "{refused:?}");
}
