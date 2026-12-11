//! `apply` and `destroy` in the tofu double: the services of the staging in
//! the services double, and the state that holds them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use sandcastle_core::{clock::Clock, process::Output};
use sandcastle_gcp::state::LOCK_OBJECT;
use serde_json::{Value, json};

use super::{
    Applied, DEPLOYER, TofuDouble, VERSION, exit,
    state::{services, uids},
    var,
};

impl TofuDouble {
    /// `apply` or `destroy`, under the backend's lock unless `-lock=false`;
    /// `made` the services this apply already created.
    pub(super) fn change(
        &self,
        verb: &str,
        args: &[String],
        (bucket, prefix): (&str, &str),
        made: &[String],
    ) -> Output {
        if let Err(refused) = self.state_mgr(bucket, prefix) {
            return refused;
        }
        let lock = format!("{prefix}/default.tflock");
        let native = !args.iter().any(|a| a == "-lock=false");
        if native
            && let Err(refused) = self.native_lock(bucket, prefix, &format!("OperationType{verb}"))
        {
            return refused;
        }
        let held = self
            .google
            .object(bucket, &format!("{prefix}/{LOCK_OBJECT}"));
        let name = var(args, "name").unwrap_or_default().to_owned();
        let old = self.state(bucket, prefix);
        let state = if verb == "apply" {
            let applied = Applied::of(args, held.map(|(_, b)| serde_json::from_slice(&b).unwrap()));
            let served = applied.served();
            self.applies.lock().unwrap().push(applied);
            match self.applied(&name, &served, old.as_ref(), made) {
                Ok(state) => state,
                Err(conflict) => {
                    if native {
                        self.google.remove(bucket, &lock);
                    }
                    return exit(1, "", &conflict);
                }
            }
        } else {
            for resource in services(old.as_ref()) {
                self.google.services.drop_service(&resource);
                self.google.run.drop_job(&resource);
            }
            json!({"version": 4, "terraform_version": VERSION, "resources": [], "outputs": {}})
        };
        let key = format!("{prefix}/default.tfstate");
        self.google
            .put(bucket, &key, state.to_string().as_bytes(), None)
            .unwrap();
        if native {
            self.google.remove(bucket, &lock);
        }
        exit(0, &format!("{verb} complete!\n"), "")
    }

    /// The full name of the staging `name`'s service `svc`.
    fn full(&self, name: &str, svc: &str) -> String {
        format!("{}/services/{}-{name}-{svc}", self.parent, self.instance)
    }

    /// Creates the service `full` of the staging `name`, as the deployer
    /// now: its `uid`.
    fn create(&self, name: &str, full: &str) -> String {
        let labels = [
            ("sandcastle", name),
            ("sandcastle-instance", &self.instance),
        ];
        let services = &self.google.services;
        services.service(full, &labels, DEPLOYER, self.clock.now())
    }

    /// The short and full name of the staging `name`'s migration job of
    /// hello, when the stack declares it ([`TofuDouble::migrate`]) and
    /// serves hello.
    fn migration(&self, name: &str, served: &BTreeSet<String>) -> Option<(String, String)> {
        let declared = *self.migrate.lock().unwrap() > 0 && served.contains("hello");
        let id = format!("{}-{name}-hello-migrate", self.instance);
        declared.then(|| (id.clone(), format!("{}/jobs/{id}", self.parent)))
    }

    /// Creates the migration job `full` of the staging `name`, as the
    /// deployer now: its `uid`.
    fn create_job(&self, name: &str, full: &str) -> String {
        let labels = [
            ("sandcastle", name),
            ("sandcastle-instance", &self.instance),
        ];
        let (at, tasks) = (self.clock.now(), *self.migrate.lock().unwrap());
        self.google
            .run
            .labelled_job(full, &labels, DEPLOYER, at, tasks)
    }

    /// Creates the services of `-var images=…` and `-var assets=…`, and the
    /// migration job, that are not there, before the state holds them:
    /// their full names.
    pub(super) fn create_unrecorded(&self, args: &[String]) -> Vec<String> {
        let name = var(args, "name").unwrap_or_default();
        let served = Applied::of(args, None).served();
        let existing = self.google.services.services();
        let missing = served.iter().map(|svc| self.full(name, svc));
        let mut missing: Vec<_> = missing.filter(|f| !existing.contains_key(f)).collect();
        for full in &missing {
            self.create(name, full);
        }
        if let Some((_, full)) = self.migration(name, &served)
            && !self.google.run.jobs().contains_key(&full)
        {
            self.create_job(name, &full);
            missing.push(full);
        }
        missing
    }

    /// The state after an apply serving `served` for the staging `name`: one
    /// service per image or asset bundle, kept with its `uid` when the state `old` holds it
    /// (or this apply made it, `made`); a service of that name outside the
    /// state is the provider's conflict, before anything is created.
    fn applied(
        &self,
        name: &str,
        served: &BTreeSet<String>,
        old: Option<&Value>,
        made: &[String],
    ) -> Result<Value, String> {
        let held = uids(old);
        let existing = self.google.services.services();
        let jobs = self.google.run.jobs();
        let migration = self.migration(name, served);
        let all = served.iter().map(|svc| (self.full(name, svc), &existing));
        let all = all.chain(migration.iter().map(|(_, full)| (full.clone(), &jobs)));
        for (full, existing) in all {
            if existing
                .get(&full)
                .is_some_and(|uid| !held.contains(uid) && !made.contains(&full))
            {
                return Err(format!(
                    "Error: Error creating Service: googleapi: Error 409: Resource '{full}' already exists.\n"
                ));
            }
        }
        let (mut resources, mut urls, mut probes) = (Vec::new(), json!({}), Vec::new());
        for svc in served {
            let id = format!("{}-{name}-{svc}", self.instance);
            let full = self.full(name, svc);
            let existing = existing.get(&full).cloned();
            let uid = existing.unwrap_or_else(|| self.create(name, &full));
            resources.push(json!({
                "module": format!("module.{svc}"), "mode": "managed",
                "type": "google_cloud_run_v2_service", "name": "service",
                "provider": "provider[\"registry.opentofu.org/hashicorp/google\"]",
                "instances": [{"schema_version": 0, "attributes": {"name": id, "uid": uid, "id": full}}],
            }));
            let url = format!("https://{id}-123456789012.europe-west1.run.app");
            probes.push(json!({"url": format!("{url}/")}));
            urls[svc] = json!(url);
        }
        let mut sandcastle = json!({"urls": urls, "probes": probes});
        if let Some((id, full)) = migration {
            let uid = jobs.get(&full).cloned();
            let uid = uid.unwrap_or_else(|| self.create_job(name, &full));
            resources.push(json!({
                "mode": "managed", "type": "google_cloud_run_v2_job", "name": "hello_migrate",
                "provider": "provider[\"registry.opentofu.org/hashicorp/google\"]",
                "instances": [{"schema_version": 0, "attributes": {"name": id, "uid": uid, "id": full}}],
            }));
            sandcastle["migrate"] = json!([id]);
        }
        Ok(json!({
            "version": 4, "terraform_version": VERSION, "resources": resources,
            "outputs": {"sandcastle": {"value": sandcastle, "type": "dynamic"}},
        }))
    }
}

impl Applied {
    /// What `apply` or `import` gets with `args`: each asset directory's
    /// files read as the stack would read them.
    pub(super) fn of(args: &[String], lock: Option<Value>) -> Self {
        let parse = |name| -> BTreeMap<String, String> {
            serde_json::from_str(var(args, name).unwrap_or("{}")).unwrap()
        };
        let assets = parse("assets").into_iter();
        let assets = assets.map(|(svc, dir)| (svc, files(Path::new(&dir), Path::new(&dir))));
        Self {
            images: parse("images"),
            assets: assets.collect(),
            lock,
        }
    }

    /// The services it serves: one per image and per asset bundle.
    fn served(&self) -> BTreeSet<String> {
        self.images
            .keys()
            .chain(self.assets.keys())
            .cloned()
            .collect()
    }
}

/// The files under `dir`, by their paths from `root`, links followed: an
/// error string for an unreadable one (a digest given where a directory is
/// due reads as none).
fn files(root: &Path, dir: &Path) -> BTreeMap<String, Result<Vec<u8>, String>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        let name = dir.display().to_string();
        return BTreeMap::from([(name, Err("not a directory".into()))]);
    };
    let mut found = BTreeMap::new();
    for entry in entries.map(Result::unwrap) {
        let path = entry.path();
        if path.is_dir() {
            found.extend(files(root, &path));
            continue;
        }
        let name = path.strip_prefix(root).unwrap().display().to_string();
        found.insert(name, std::fs::read(&path).map_err(|e| e.to_string()));
    }
    found
}
