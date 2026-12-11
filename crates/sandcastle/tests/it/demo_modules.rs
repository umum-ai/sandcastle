//! The demo's service module, read as a create's trust check reads it (no
//! tofu): the services of the config `stack_control` writes that have a
//! `module`, at each ref of their repository and of the stack's.

use crate::stand;

use std::{collections::BTreeSet, path::Path};

use sandcastle_core::{closure::Closure, config::Config, trust};
use stand::{config, refs};

/// The services with a module: (name, repo directory of demo/repos, module).
fn with_module(c: &Config) -> Vec<(String, String, String)> {
    let services = c.services.iter();
    let modules =
        services.filter_map(|(n, s)| Some((n.clone(), s.repo.clone(), s.module.clone()?)));
    let modules: Vec<_> = modules.collect();
    assert_ne!(
        modules,
        [] as [(
            std::string::String,
            std::string::String,
            std::string::String
        ); 0]
    );
    modules
}

/// The refs of a service's repository that are meant to be refused at
/// trust.
const REFUSED: [&str; 2] = ["remote-module", "escaping-module"];

fn service_closure(repo: &str, r: &str, module: &str) -> anyhow::Result<Closure> {
    stand::service(&config(), &stand::Fake::load(), repo, r, module)
}

fn digest(repo: &str, r: &str, module: &str) -> String {
    let closure = service_closure(repo, r, module).unwrap();
    trust::digest(trust::SERVICE, &closure)
}

/// The code-only refs and the stand's first refs hold main's module; one ref
/// changes it; two cannot be approved.
#[test]
fn each_ref_of_a_service_with_a_module_shows_its_case() {
    for (name, repo, module) in with_module(&config()) {
        let main = digest(&repo, "main", &module);
        for r in ["feature", "broken"] {
            assert_eq!(digest(&repo, r, &module), main, "{name}@{r}");
        }
        assert_ne!(digest(&repo, "module-change", &module), main, "{name}");
        let refused = |r: &str| format!("{:#}", service_closure(&repo, r, &module).unwrap_err());
        let escaping = refused("escaping-module");
        assert!(
            escaping.contains("escaping.tf") && escaping.contains("../../outside"),
            "{escaping}"
        );
        let remote = refused("remote-module");
        assert!(
            remote.contains("remote.tf")
                && remote.contains("git::https://github.com/demo/modules.git//page?ref=v1")
                && remote.contains("its ref must be a full commit SHA"),
            "{remote}"
        );
        // each refusal's message as a create gets it, prefixed by the
        // service and its repository: demo_infra's
        // pinned_modules_need_approval_and_invalid_sources_fail_at_trust
    }
}

/// The providers a directory's `.tf` files require, as the lock file names
/// them.
fn required(dir: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "tf") {
            continue;
        }
        let body = hcl::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let terraform = body
            .blocks()
            .filter(|b| b.identifier.as_str() == "terraform");
        for block in terraform.flat_map(|b| b.body.blocks()) {
            if block.identifier.as_str() != "required_providers" {
                continue;
            }
            for attribute in block.body.attributes() {
                let hcl::Expression::Object(object) = &attribute.expr else {
                    panic!("{}: {attribute:?}", path.display());
                };
                for (key, value) in object {
                    if key.to_string().trim_matches('"') == "source" {
                        let hcl::Expression::String(source) = value else {
                            panic!("{}: {value:?}", path.display());
                        };
                        // each binary resolves it from its own registry
                        out.insert(format!("registry.opentofu.org/{source}"));
                        out.insert(format!("registry.terraform.io/{source}"));
                    }
                }
            }
        }
    }
    out
}

/// The module uses only providers the stack's lock file pins: the module
/// has no lock file of its own.
#[test]
fn a_service_module_uses_only_providers_the_stacks_lock_file_pins() {
    let c = config();
    let fake = stand::Fake::load();
    let lock = fake
        .tree(&c.stack.repo, "main")
        .join(&c.stack.path)
        .join(".terraform.lock.hcl");
    let lock = hcl::parse(&std::fs::read_to_string(lock).unwrap()).unwrap();
    let pinned: BTreeSet<String> = lock
        .blocks()
        .filter(|b| b.identifier.as_str() == "provider")
        .map(|b| b.labels[0].as_str().to_owned())
        .collect();
    for (name, repo, module) in with_module(&c) {
        for (r, cfg) in refs(&repo)
            .iter()
            .flat_map(|r| stand::configs().map(|c| (r, c)))
        {
            let closure = stand::service(&cfg, &fake, &repo, r, &module);
            if REFUSED.contains(&r.as_str()) {
                assert!(closure.is_err(), "{name}@{r}");
                continue;
            }
            for d in closure.unwrap().directories {
                let declared = required(&fake.tree(&repo, r).join(&d));
                assert!(
                    declared.is_subset(&pinned),
                    "{name}@{r}/{d}: {declared:?} {pinned:?}"
                );
            }
        }
    }
}

/// Every ref of the stack's repository, but those meant to be refused, has a
/// closure with a call to each service with a module; every ref of such a
/// service's repository, but those, has a closure of its module.
#[test]
fn the_stack_calls_each_service_module_at_every_approvable_ref() {
    let c = config();
    let modules = with_module(&c);
    let fake = stand::Fake::load();
    for r in refs(&c.stack.repo) {
        let closure = stand::stack(&c, &fake, &r);
        let refused = ["remote-unlisted", "remote-registry", "remote-other-host"];
        if REFUSED.contains(&r.as_str()) || refused.contains(&r.as_str()) {
            assert!(closure.is_err(), "{r}");
            continue;
        }
        let edges = closure.unwrap_or_else(|e| panic!("{r}: {e:#}")).edges;
        for (name, _, _) in &modules {
            let edge = (
                c.stack.path.clone(),
                format!("../svc/{name}"),
                format!("service:{name}"),
            );
            assert!(edges.contains(&edge), "{r}: {edges:?}");
        }
    }
    for (name, repo, module) in &modules {
        for r in refs(repo).iter().filter(|r| !REFUSED.contains(&r.as_str())) {
            if let Err(e) = service_closure(repo, r, module) {
                panic!("{name}@{r}: {e:#}");
            }
        }
    }
}
