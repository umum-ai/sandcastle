//! The tests of the containers a state holds, and of those outside it.

use super::*;

/// A state of format version 4 as `OpenTofu` writes it: the notice's
/// container in a child module, a data source and an image carrying
/// the stray's id, and a root container.
fn state(stray: &str) -> String {
    json!({
        "version": 4,
        "terraform_version": "1.13.11",
        "serial": 7,
        "lineage": "0d9c3f0e-0000-4000-8000-000000000000",
        "outputs": {"sandcastle": {"value": {"urls": {}}, "type": "dynamic", "sensitive": true}},
        "resources": [
            {"module": "module.notice", "mode": "managed", "type": "docker_container", "name": "notice",
             "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
             "instances": [{"schema_version": 2, "attributes": {"id": "a".repeat(64), "name": "sandcastle_epic-a_demo_notice"}, "sensitive_attributes": []}]},
            {"mode": "data", "type": "docker_container", "name": "seen",
             "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
             "instances": [{"schema_version": 0, "attributes": {"id": stray, "name": "x"}}]},
            {"mode": "managed", "type": "docker_image", "name": "web",
             "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
             "instances": [{"schema_version": 0, "attributes": {"id": stray}}]},
            {"mode": "managed", "type": "docker_container", "name": "web",
             "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
             "instances": [{"index_key": 0, "schema_version": 2, "attributes": {"id": "b".repeat(64), "name": "sandcastle_epic-a_demo_web"}}]}
        ]
    })
    .to_string()
}

#[test]
fn the_state_holds_its_managed_containers_in_any_module_and_nothing_else_with_their_ids() {
    let stray = "c".repeat(64);
    let held = held_containers(&state(&stray)).unwrap();
    assert_eq!(held, BTreeSet::from(["a".repeat(64), "b".repeat(64)]));
    assert!(held_containers(r#"{"version": 3, "resources": []}"#).is_err());
    assert!(held_containers("not json").is_err());
}

fn labelled(name: &str, id: &str) -> Labelled {
    Labelled {
        name: name.into(),
        id: id.into(),
        created: None,
        by_instance: true,
    }
}

/// The containers outside the state come from its file alone: no `init`,
/// no `apply`, no command at all; a renamed container is held by its
/// id, and one with a held container's name but another id is not.
#[tokio::test]
async fn a_container_outside_the_state_is_found_with_no_command_run() {
    let launcher = Arc::new(Recorder::default());
    let data = tempfile::tempdir().unwrap();
    let tofu = tofu(launcher.clone(), data.path());
    let stray = "c".repeat(64);
    let found = [
        labelled("renamed", &"a".repeat(64)),
        labelled("sandcastle_epic-a_demo_web", &"d".repeat(64)),
        labelled("stray", &stray),
    ];
    // no state file: every one is outside
    let outside = tofu.outside(&request(), &found).await.unwrap();
    assert_eq!(outside.len(), 3);
    std::fs::create_dir_all(&tofu.state_dir).unwrap();
    std::fs::write(tofu.state_dir.join("demo.tfstate"), state(&stray)).unwrap();
    let outside = tofu.outside(&request(), &found).await.unwrap();
    let named: Vec<_> = outside.iter().map(|o| (&*o.name, &*o.id)).collect();
    assert_eq!(
        named,
        [
            ("sandcastle_epic-a_demo_web", "d".repeat(64).as_str()),
            ("stray", stray.as_str())
        ]
    );
    assert_eq!(
        outside[1].import,
        crate::import_command(&tofu.settings, &request(), &stray)
    );
    assert!(launcher.0.lock().unwrap().is_empty());
    assert!(tofu.plugin_cache.is_dir());
}
