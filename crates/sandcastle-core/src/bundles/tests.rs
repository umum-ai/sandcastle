//! The unit tests of the bundles: their layout, walk, store and read.

use super::*;

#[test]
fn files_round_trip_bytes_and_exec_bits() {
    let dir = tempfile_dir();
    let bundle = Bundle {
        files: vec![
            File {
                path: "stack/main.tf".into(),
                exec: false,
                bytes: b"# main".to_vec(),
            },
            File {
                path: "tools/run".into(),
                exec: true,
                bytes: vec![0, 0xff, b'\n'],
            },
        ],
        path: "stack".into(),
        modules: BTreeMap::new(),
        overrides: BTreeMap::new(),
        empty: Vec::new(),
        inputs: StackInputs {
            name: "demo".into(),
            images: BTreeMap::new(),
            assets: BTreeMap::new(),
            refs: BTreeMap::new(),
        },
        env: BTreeMap::new(),
        env_secrets: BTreeMap::new(),
        read_state: Vec::new(),
        iac: IacBinary {
            binary: "tofu".into(),
            version: "1.13.0".into(),
            checksum: "0".repeat(64),
        },
    };
    let module = bundle.materialise(&dir.join("out")).unwrap();
    assert_eq!(module, dir.join("out/stack"));
    let mut files = Vec::new();
    walk(&dir.join("out"), "", &mut files, "the stack").unwrap();
    let again = Bundle {
        files,
        ..bundle.clone()
    };
    assert_eq!(again, bundle);
    let json: Bundle = serde_json::from_slice(&bundle.serialized()).unwrap();
    assert_eq!(json.digest(), bundle.digest());
    std::fs::remove_dir_all(dir).unwrap();
}

fn file(path: &str) -> File {
    File {
        path: path.into(),
        exec: false,
        bytes: path.as_bytes().to_vec(),
    }
}

/// A module's link reaches its files; the area takes a name no stack
/// file has, and a stack at the root goes under a directory of its own.
#[test]
fn a_layout_links_each_module_beside_the_stack() {
    let module =
        |entry: &str, paths: &[&str]| (entry.to_owned(), paths.iter().map(|p| file(p)).collect());
    let modules = BTreeMap::from([(
        "web".to_owned(),
        module(
            "deploy/app",
            &["deploy/app/main.tf", "deploy/shared/main.tf"],
        ),
    )]);
    let stack = vec![file("infra/stack/main.tf"), file("sandcastle-modules/x.tf")];
    let (files, path, entries, ..) =
        layout("infra/stack", stack, modules.clone(), Remotes::default());
    assert_eq!(path, "infra/stack");
    assert_eq!(entries["web"], "sandcastle-modules-2/web/deploy/app");
    let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "infra/stack/main.tf",
            "sandcastle-modules-2/web/deploy/app/main.tf",
            "sandcastle-modules-2/web/deploy/shared/main.tf",
            "sandcastle-modules/x.tf",
        ]
    );
    let bundle = |(files, path, modules, overrides)| Bundle {
        files,
        path,
        modules,
        overrides,
        empty: Vec::new(),
        inputs: StackInputs {
            name: "demo".into(),
            images: BTreeMap::new(),
            assets: BTreeMap::new(),
            refs: BTreeMap::new(),
        },
        env: BTreeMap::new(),
        env_secrets: BTreeMap::new(),
        read_state: Vec::new(),
        iac: IacBinary {
            binary: "tofu".into(),
            version: "1.13.11".into(),
            checksum: "0".repeat(64),
        },
    };
    let dir = tempfile_dir();
    let root = bundle((files, path, entries, BTreeMap::new()))
        .materialise(&dir.join("a"))
        .unwrap();
    let read = |p: &str| std::fs::read_to_string(root.join(p)).unwrap();
    assert_eq!(read("../svc/web/main.tf"), "deploy/app/main.tf");
    assert_eq!(
        read("../svc/web/../shared/main.tf"),
        "deploy/shared/main.tf"
    );
    let (files, path, entries, ..) = layout("", vec![file("main.tf")], modules, Remotes::default());
    assert_eq!(path, ROOT_STACK);
    assert_eq!(entries["web"], "sandcastle-modules/web/deploy/app");
    let root = bundle((files, path, entries, BTreeMap::new()))
        .materialise(&dir.join("b"))
        .unwrap();
    assert_eq!(read_at(&root, "main.tf"), "main.tf");
    assert_eq!(read_at(&root, "../svc/web/main.tf"), "deploy/app/main.tf");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A reached directory under which no file of the bundle lies is kept,
/// at its place in the bundle, and materialised empty.
#[test]
fn a_reached_directory_with_no_file_is_materialised_empty() {
    use crate::closure::{Pin, Place};
    let own = |dir: &str| Place {
        pin: None,
        dir: dir.into(),
    };
    let pin = Pin {
        repo: "demo/modules".into(),
        sha: "a".repeat(40),
    };
    let remotes = Remotes {
        reached: vec![
            (None, own("")),
            (None, own("modules/tofu-only")),
            (Some("web".into()), own("deploy/app")),
            (Some("web".into()), own("deploy/empty")),
            (
                None,
                Place {
                    pin: Some(pin),
                    dir: "net".into(),
                },
            ),
        ],
        ..Remotes::default()
    };
    let modules = BTreeMap::from([(
        "web".to_owned(),
        ("deploy/app".to_owned(), vec![file("deploy/app/main.tf")]),
    )]);
    let (files, path, modules, overrides, empty) =
        layout("", vec![file("main.tf")], modules, remotes);
    let remote = format!("sandcastle-remote/demo/modules/{}/net", "a".repeat(40));
    assert_eq!(
        empty,
        [
            "sandcastle-modules/web/deploy/empty".to_owned(),
            remote.clone(),
            "stack/modules/tofu-only".to_owned(),
        ]
    );
    let bundle = Bundle {
        files,
        path,
        modules,
        overrides,
        empty,
        inputs: StackInputs {
            name: "demo".into(),
            images: BTreeMap::new(),
            assets: BTreeMap::new(),
            refs: BTreeMap::new(),
        },
        env: BTreeMap::new(),
        env_secrets: BTreeMap::new(),
        read_state: Vec::new(),
        iac: IacBinary {
            binary: "terraform".into(),
            version: "1.17.3".into(),
            checksum: "0".repeat(64),
        },
    };
    let dir = tempfile_dir();
    let root = bundle.materialise(&dir.join("a")).unwrap();
    assert!(root.join("modules/tofu-only").is_dir());
    assert!(dir.join("a").join(&remote).is_dir());
    assert!(root.join("../svc/web/../empty").is_dir());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Sandcastle's override file takes no name a reached directory left
/// empty holds.
#[test]
fn the_override_file_avoids_an_empty_directory_of_its_name() {
    let bundle = Bundle {
        files: vec![file("stack/main.tf")],
        path: "stack".into(),
        modules: BTreeMap::new(),
        overrides: BTreeMap::new(),
        empty: vec!["stack/sandcastle_override.tf.json".into()],
        inputs: StackInputs {
            name: "demo".into(),
            images: BTreeMap::new(),
            assets: BTreeMap::new(),
            refs: BTreeMap::new(),
        },
        env: BTreeMap::new(),
        env_secrets: BTreeMap::new(),
        read_state: Vec::new(),
        iac: IacBinary {
            binary: "terraform".into(),
            version: "1.17.3".into(),
            checksum: "0".repeat(64),
        },
    };
    assert_eq!(
        bundle.override_name("stack"),
        "sandcastle_override_sandcastle_override.tf.json"
    );
}

fn read_at(root: &Path, p: &str) -> String {
    std::fs::read_to_string(root.join(p)).unwrap()
}

fn tempfile_dir() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sandcastle-bundle-{}",
        crate::builds::attempt_id().unwrap()
    ));
    std::fs::create_dir(&dir).unwrap();
    dir
}
