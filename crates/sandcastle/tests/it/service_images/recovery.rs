//! Boundaries at which a new default, a new repository or an unreadable
//! run could otherwise lose the previous publication.
use super::{Workflow, actions, configure, local, reference, stage};
use sandcastle_core::{process::Cmd, staging::Status};
use serde_json::{Value, json};
use std::sync::Arc;

#[tokio::test]
async fn an_unseen_dispatch_keeps_its_claim_until_run_lookup_recovers() {
    let (mut h, _, mut clients) = local();
    let workflow = Arc::new(Workflow::default());
    workflow.lose_response();
    workflow.hidden(true);
    clients.github_api = workflow.serve().await;
    let settings = actions(h.data.path());
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let result = h.driven(h.run("first", 1)).await;
    assert_eq!(result.status, Status::Failed);
    let entries = h.store.dump();
    let claim = entries
        .iter()
        .find(|(key, _)| key.starts_with("builds/"))
        .unwrap()
        .1;
    let claim: Value = serde_json::from_slice(&claim.value).unwrap();
    assert_eq!(claim["state"], "claimed");
    assert_eq!(claim["dispatched"], true);
    workflow.hidden(false);
    h.create("first", json!({})).await.unwrap();
    let recovered = h.driven(h.run("first", 2)).await;
    assert_eq!(recovered.status, Status::Ready, "{recovered:?}");
    assert_eq!(workflow.inputs().len(), 1);
    assert_eq!(recovered.builds["hello"].from.seq, 1);
}

#[tokio::test]
async fn replay_uses_the_original_package_and_sweep_protects_an_extra_tag() {
    let (mut h, _, mut clients) = local();
    let workflow = Arc::new(Workflow::default());
    clients.github_api = workflow.serve().await;
    let settings = actions(h.data.path());
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let stopped = h.faults.arm("after-pending");
    let id = h.executor.last("first");
    tokio::select! {
        reached=stopped=>reached.unwrap(),
        result=h.run("first",1)=>panic!("{result:?}"),
    }
    h.executor.kill(&id);
    let mut rotated = settings.clone();
    rotated.github_actions.as_mut().unwrap().package = "new-package".into();
    rotated.previous.push(settings);
    configure(&mut h, &clients, &rotated);
    sandcastle_server::reconcile(&h.ops).await;
    let result = h.run("first", 1).await;
    assert_eq!(result.status, Status::Ready, "{result:?}");
    assert_eq!(
        h.iac.applies.lock().unwrap()[0].request.inputs.images["hello"],
        reference()
    );
    assert_eq!(workflow.inputs().len(), 1);
    stage(&h, true).await;
    workflow.tags(vec!["foreign".into()]);
    sandcastle_server::reconcile(&h.ops).await;
    assert!(!workflow.deleted());
    workflow.tags(Vec::new());
    sandcastle_server::reconcile(&h.ops).await;
    assert!(workflow.deleted());
}

#[tokio::test]
async fn wrong_pin_missing_credentials_and_incompatible_visibility_never_dispatch() {
    let (mut h, docker, mut clients) = local();
    let workflow = Arc::new(Workflow::default());
    clients.github_api = workflow.serve().await;
    let mut settings = actions(h.data.path());
    let original = settings.github_actions.as_ref().unwrap().commit.clone();
    settings.github_actions.as_mut().unwrap().commit = "a".repeat(40);
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let failed = h.run("first", 1).await;
    assert!(failed.error.unwrap().message.contains("workflow tag"));
    settings.github_actions.as_mut().unwrap().commit = original;
    std::fs::remove_file(h.data.path().join("workflow.token")).unwrap();
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let failed = h.run("first", 2).await;
    assert!(
        failed
            .error
            .unwrap()
            .message
            .contains("dispatch_token_file")
    );
    settings.github_actions.as_mut().unwrap().private = true;
    clients.delivery = Arc::new(sandcastle::builders::Direct);
    assert!(clients.compose(&settings).is_err());
    assert_eq!(workflow.inputs(), [] as [Value; 0]);
    assert!(docker.calls.lock().unwrap().is_empty());
    assert_eq!(h.buildx.builds(), [] as [Cmd; 0]);
}

#[tokio::test]
async fn action_tokens_need_distinct_absolute_paths_and_raw_values() {
    let (mut h, _, mut clients) = local();
    let workflow = Arc::new(Workflow::default());
    clients.github_api = workflow.serve().await;
    let mut settings = actions(h.data.path());
    let files = settings.github_actions.as_mut().unwrap();
    let ghcr = files.ghcr_token_file.clone();
    files.ghcr_token_file.clone_from(&files.dispatch_token_file);
    assert!(clients.compose(&settings).is_err());
    settings.github_actions.as_mut().unwrap().ghcr_token_file = "relative.token".into();
    assert!(clients.compose(&settings).is_err());
    std::fs::write(&ghcr, "Bearer secret-value\n").unwrap();
    settings.github_actions.as_mut().unwrap().ghcr_token_file = ghcr;
    configure(&mut h, &clients, &settings);
    h.create("first", json!({})).await.unwrap();
    let result = h.run("first", 1).await;
    assert_eq!(result.status, Status::Failed);
    let error = result.error.unwrap();
    assert!(error.message.contains("ghcr_token_file"), "{error:?}");
    assert!(!format!("{error:?}").contains("secret-value"));
    assert_eq!(workflow.inputs(), [] as [Value; 0]);
}
