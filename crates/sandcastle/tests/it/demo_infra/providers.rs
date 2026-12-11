//! The providers: every closure directory uses only providers the stack's
//! lock file pins.

use super::*;

/// The provider sources (`kreuzwerker/docker`) a directory's `.tf` files
/// declare in `required_providers`, and whether it has a `docker_*` resource.
fn providers(dir: &Path) -> (BTreeSet<String>, bool) {
    let (mut declared, mut docker) = (BTreeSet::new(), false);
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "tf") {
            continue;
        }
        let body = hcl::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for block in body.blocks() {
            match block.identifier.as_str() {
                "terraform" => {
                    let required = block
                        .body
                        .blocks()
                        .filter(|b| b.identifier.as_str() == "required_providers");
                    for attribute in required.flat_map(|b| b.body.attributes()) {
                        let hcl::Expression::Object(object) = &attribute.expr else {
                            panic!("{}: {attribute:?}", path.display());
                        };
                        for (key, value) in object {
                            if key.to_string().trim_matches('"') == "source" {
                                let hcl::Expression::String(source) = value else {
                                    panic!("{}: {value:?}", path.display());
                                };
                                declared.insert(source.clone());
                            }
                        }
                    }
                }
                "resource" => {
                    let kind = block.labels.first().map(|l| l.as_str().to_owned());
                    docker |= kind.is_some_and(|k| k.starts_with("docker_"));
                }
                _ => {}
            }
        }
    }
    (declared, docker)
}

/// In every ref, the stack's lock file pins every provider a directory of
/// the closure (`OpenTofu`'s and Terraform's) requires, under `OpenTofu`'s registry and under Terraform's
/// (one version, one constraints and one set of hashes each), and each directory with a Docker resource declares
/// the Docker provider itself.
#[test]
fn every_closure_directory_uses_only_providers_the_stacks_lock_file_pins() {
    let fake = stand::Fake::load();
    for r in REFS {
        let lock =
            std::fs::read_to_string(fake.tree("demo/infra", r).join("stack/.terraform.lock.hcl"))
                .unwrap();
        let lock = hcl::parse(&lock).unwrap();
        let locked: BTreeMap<String, String> = lock
            .blocks()
            .filter(|b| b.identifier.as_str() == "provider")
            .map(|b| {
                (
                    b.labels[0].as_str().to_owned(),
                    hcl::to_string(&b.body).unwrap(),
                )
            })
            .collect();
        // both registries' blocks of one provider say the same
        let mut pinned = BTreeSet::new();
        for (address, body) in &locked {
            let Some(source) = address.strip_prefix("registry.opentofu.org/") else {
                continue;
            };
            let terraform = format!("registry.terraform.io/{source}");
            assert_eq!(locked.get(&terraform), Some(body), "{r}: {address}");
            pinned.insert(source.to_owned());
        }
        assert_eq!(locked.len(), 2 * pinned.len(), "{r}: {locked:?}");
        // under each binary's selection: a ref refused at trust has no
        // closure, its directories as main's; a remote module's in its
        // repository at the pinned commit
        let root = fake.tree("demo/infra", r);
        let mut directories: Vec<PathBuf> = Vec::new();
        for c in stand::configs() {
            let closure = stand::stack(&c, &fake, r)
                .unwrap_or_else(|_| stand::stack(&c, &fake, "main").unwrap());
            directories.extend(closure.directories.iter().map(|d| root.join(d)));
            for remote in &closure.remotes {
                let root = fake.tree(&remote.repo, &remote.sha);
                directories.extend(remote.directories.iter().map(|d| root.join(d)));
            }
        }
        for dir in directories {
            let (declared, docker) = providers(&dir);
            assert!(
                declared.is_subset(&pinned),
                "{r}: {dir:?}: {declared:?} {pinned:?}"
            );
            if docker {
                assert!(declared.contains("kreuzwerker/docker"), "{r}: {dir:?}");
            }
        }
    }
}
