//! The double of `tofu` on the `gcs` backend: a `Launcher` that answers the
//! commands `GcsTofu` runs as `OpenTofu` documents them, its state and lock
//! in the storage double and the stack's one Cloud Run service per built
//! image in the services double. It does not read the stack.
//!
//! - `init` reads the backend of its `-chdir` (the override file, or the
//!   scratch module's `backend.tf.json`): its bucket and prefix.
//! - `init`, `apply` and `destroy` get the backend's state manager, which
//!   creates a missing `<prefix>/default.tfstate` (an empty state) under the
//!   native lock whatever `-lock` says: `<prefix>/default.tflock` written
//!   only while absent, else `Error acquiring the state lock`, then removed.
//! - `apply` and `destroy` lock as the backend does unless `-lock=false`:
//!   `<prefix>/default.tflock` written only while absent, else `Error
//!   acquiring the state lock`, removed at the end. They write
//!   `<prefix>/default.tfstate`, format 4: after an apply, one
//!   `google_cloud_run_v2_service` per image of `-var images=…` (its `uid`
//!   the service's in the double, which the apply makes, labelled with the
//!   staging and the instance) and the `sandcastle` output; after a destroy,
//!   no resource (the services dropped).
//! - `import <address> <id>` gets the state manager and locks as `apply`
//!   does; the `id` is a service's full name in the services double, put in
//!   the state at `address` (`[module.<m>.]<type>.<name>`) with its `uid`;
//!   an address already in the state, or an unknown service, fails.
//! - `apply` and `destroy` yield once before they change anything: an
//!   execution stopped then (`mid-apply`, `mid-destroy`) changed nothing.
//! - `output -json` prints the state's outputs; `state list` the state's
//!   addresses, or exits 1 with `No state file was found!` without one;
//!   `version -json` reports 1.13.11.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use sandcastle_core::process::{Cmd, Launcher, Output};
use sandcastle_gcp::{double::Google, state::LOCK_OBJECT};
use sandcastle_iac::gcs::BACKEND_FILE;
use serde_json::{Value, json};

/// The version the double reports.
pub const VERSION: &str = "1.13.11";

/// One apply, as the double saw it.
#[derive(Debug, Clone)]
pub struct Applied {
    /// `-var images=…`: each service's image.
    pub images: BTreeMap<String, String>,
    /// Sandcastle's record at the state's prefix while it ran.
    pub lock: Option<Value>,
}

pub struct TofuDouble {
    google: Arc<Google>,
    /// `projects/{p}/locations/{r}`: where the services are.
    parent: String,
    /// The label `sandcastle-instance` of the services.
    instance: String,
    /// Each `-chdir` initialised: its bucket and prefix.
    backends: Mutex<BTreeMap<PathBuf, (String, String)>>,
    pub applies: Mutex<Vec<Applied>>,
    /// Every command, in order.
    pub commands: Mutex<Vec<Cmd>>,
}

fn exit(code: i32, stdout: &str, stderr: &str) -> Output {
    Output {
        code: Some(code),
        stdout: stdout.into(),
        stderr: stderr.into(),
    }
}

/// The value of `-var <name>=…` among `args`.
fn var<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let prefix = format!("{name}=");
    args.windows(2)
        .find(|w| w[0] == "-var" && w[1].starts_with(&prefix))
        .map(|w| &w[1][prefix.len()..])
}

impl TofuDouble {
    pub fn new(google: Arc<Google>, parent: &str, instance: &str) -> Self {
        Self {
            google,
            parent: parent.into(),
            instance: instance.into(),
            backends: Mutex::default(),
            applies: Mutex::default(),
            commands: Mutex::default(),
        }
    }

    fn init(&self, dir: &Path) -> Output {
        let file = [BACKEND_FILE, "backend.tf.json"]
            .iter()
            .map(|f| dir.join(f))
            .find(|f| f.exists());
        let Some(file) = file else {
            return exit(1, "", "Error: the double runs only on the gcs backend\n");
        };
        let backend: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let gcs = &backend["terraform"]["backend"]["gcs"];
        let at = (
            gcs["bucket"].as_str().unwrap().to_owned(),
            gcs["prefix"].as_str().unwrap().to_owned(),
        );
        if let Err(refused) = self.state_mgr(&at.0, &at.1) {
            return refused;
        }
        self.backends.lock().unwrap().insert(dir.into(), at);
        exit(
            0,
            "Successfully configured the backend \"gcs\"!\nOpenTofu has been successfully initialized!\n",
            "",
        )
    }

    fn state(&self, bucket: &str, prefix: &str) -> Option<Value> {
        let (_, bytes) = self
            .google
            .object(bucket, &format!("{prefix}/default.tfstate"))?;
        Some(serde_json::from_slice(&bytes).unwrap())
    }

    /// The native lock of `operation`, written only while absent.
    fn native_lock(&self, bucket: &str, prefix: &str, operation: &str) -> Result<(), Output> {
        let info = json!({"ID": "native", "Operation": operation, "Who": "tofu@double"});
        let lock = format!("{prefix}/default.tflock");
        match self
            .google
            .put(bucket, &lock, info.to_string().as_bytes(), Some(0))
        {
            Some(_) => Ok(()),
            None => Err(exit(
                1,
                "",
                "Error: Error acquiring the state lock\n\nError message: writing \"gs://…/default.tflock\" failed: googleapi: Error 412: At least one of the pre-conditions you specified did not hold., conditionNotMet\n",
            )),
        }
    }

    /// The backend's `StateMgr`: a missing state object is created empty
    /// under the native lock, whatever `-lock` says.
    fn state_mgr(&self, bucket: &str, prefix: &str) -> Result<(), Output> {
        if self.state(bucket, prefix).is_some() {
            return Ok(());
        }
        self.native_lock(bucket, prefix, "init")?;
        let empty = json!({"version": 4, "terraform_version": VERSION, "serial": 0,
            "lineage": "double", "outputs": {}, "resources": []});
        let key = format!("{prefix}/default.tfstate");
        self.google
            .put(bucket, &key, empty.to_string().as_bytes(), None)
            .unwrap();
        self.google
            .remove(bucket, &format!("{prefix}/default.tflock"));
        Ok(())
    }

    /// `apply` or `destroy`, under the backend's lock unless `-lock=false`.
    fn change(&self, verb: &str, args: &[String], bucket: &str, prefix: &str) -> Output {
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
            let images: BTreeMap<String, String> =
                serde_json::from_str(var(args, "images").unwrap_or("{}")).unwrap();
            self.applies.lock().unwrap().push(Applied {
                images: images.clone(),
                lock: held.map(|(_, b)| serde_json::from_slice(&b).unwrap()),
            });
            self.applied(&name, &images)
        } else {
            for service in services(old.as_ref()) {
                self.google.services.drop_service(&service);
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

    /// The state after an apply of `images` for the staging `name`: one
    /// service per image, kept with its `uid` when it is there.
    fn applied(&self, name: &str, images: &BTreeMap<String, String>) -> Value {
        let (mut resources, mut urls, mut probes) = (Vec::new(), json!({}), Vec::new());
        for svc in images.keys() {
            let id = format!("{}-{name}-{svc}", self.instance);
            let full = format!("{}/services/{id}", self.parent);
            let existing = self.google.services.services().get(&full).cloned();
            let uid = existing.unwrap_or_else(|| {
                let labels = [
                    ("sandcastle", name),
                    ("sandcastle-instance", &self.instance),
                ];
                self.google.services.service(&full, &labels)
            });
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
        let sandcastle = json!({"urls": urls, "probes": probes});
        json!({
            "version": 4, "terraform_version": VERSION, "resources": resources,
            "outputs": {"sandcastle": {"value": sandcastle, "type": "dynamic"}},
        })
    }
}

impl TofuDouble {
    /// `import <address> <id>`: the service `id` put in the state at
    /// `address`, under the backend's lock unless `-lock=false`.
    fn import(&self, args: &[String], bucket: &str, prefix: &str) -> Output {
        if let Err(refused) = self.state_mgr(bucket, prefix) {
            return refused;
        }
        let native = !args.iter().any(|a| a == "-lock=false");
        if native && let Err(refused) = self.native_lock(bucket, prefix, "OperationTypeImport") {
            return refused;
        }
        let imported = self.imported(args, bucket, prefix);
        if native {
            self.google
                .remove(bucket, &format!("{prefix}/default.tflock"));
        }
        imported.map_or_else(
            |e| exit(1, "", &e),
            |()| exit(0, "Import successful!\n", ""),
        )
    }

    fn imported(&self, args: &[String], bucket: &str, prefix: &str) -> Result<(), String> {
        let [.., address, id] = args else {
            return Err("Error: import needs an address and an id\n".into());
        };
        let mut state = self.state(bucket, prefix).unwrap();
        if addresses(&state).lines().any(|a| a == address) {
            return Err(format!(
                "Error: Resource already managed by OpenTofu: {address}\n"
            ));
        }
        let services = self.google.services.services();
        let uid = services
            .get(id)
            .ok_or_else(|| format!("Error: Cannot import non-existent remote object {id}\n"))?;
        let mut parts: Vec<&str> = address.rsplitn(3, '.').collect();
        parts.reverse();
        let (module, kind, name) = match parts.as_slice() {
            [module, kind, name] => (Some(*module), *kind, *name),
            [kind, name] => (None, *kind, *name),
            _ => return Err(format!("Error: Invalid address {address}\n")),
        };
        let mut resource = json!({
            "mode": "managed", "type": kind, "name": name,
            "provider": "provider[\"registry.opentofu.org/hashicorp/google\"]",
            "instances": [{"schema_version": 0, "attributes": {"uid": uid, "id": id}}],
        });
        if let Some(module) = module {
            resource["module"] = json!(module);
        }
        state["resources"].as_array_mut().unwrap().push(resource);
        let key = format!("{prefix}/default.tfstate");
        self.google
            .put(bucket, &key, state.to_string().as_bytes(), None)
            .unwrap();
        Ok(())
    }
}

/// The full names of the services a state holds.
fn services(state: Option<&Value>) -> Vec<String> {
    let resources = state.and_then(|s| s["resources"].as_array().cloned());
    let instances = resources.into_iter().flatten().flat_map(|r| {
        let all = r["instances"].as_array().cloned().unwrap_or_default();
        all.into_iter()
    });
    instances
        .filter_map(|i| i["attributes"]["id"].as_str().map(str::to_owned))
        .collect()
}

/// A state's addresses, as `state list` prints them.
fn addresses(state: &Value) -> String {
    let resources = state["resources"].as_array().into_iter().flatten();
    let lines = resources.map(|r| {
        let module = r["module"]
            .as_str()
            .map(|m| format!("{m}."))
            .unwrap_or_default();
        format!(
            "{module}{}.{}\n",
            r["type"].as_str().unwrap(),
            r["name"].as_str().unwrap()
        )
    });
    lines.collect()
}

#[async_trait]
impl Launcher for TofuDouble {
    async fn run(&self, cmd: &Cmd) -> anyhow::Result<Output> {
        let args = cmd.args.clone();
        self.commands.lock().unwrap().push(cmd.clone());
        if args.first().map(String::as_str) == Some("version") {
            let version = json!({"terraform_version": VERSION, "platform": "linux_amd64"});
            return Ok(exit(0, &version.to_string(), ""));
        }
        let dir = args
            .first()
            .and_then(|a| a.strip_prefix("-chdir="))
            .map(PathBuf::from);
        let Some(dir) = dir else {
            return Ok(exit(
                1,
                "",
                "Error: the double runs every command with -chdir\n",
            ));
        };
        let verb = args.get(1).map_or("", String::as_str);
        if verb == "init" {
            return Ok(self.init(&dir));
        }
        let backend = self.backends.lock().unwrap().get(&dir).cloned();
        let Some((bucket, prefix)) = backend else {
            return Ok(exit(
                1,
                "",
                "Error: Backend initialization required, please run \"tofu init\"\n",
            ));
        };
        Ok(match (verb, args.get(2).map(String::as_str)) {
            ("apply" | "destroy", _) => {
                tokio::task::yield_now().await;
                self.change(verb, &args, &bucket, &prefix)
            }
            ("import", _) => self.import(&args, &bucket, &prefix),
            ("output", _) => {
                let state = self.state(&bucket, &prefix).unwrap_or_else(|| json!({}));
                let mut outputs = state["outputs"].clone();
                for output in outputs
                    .as_object_mut()
                    .into_iter()
                    .flat_map(|o| o.values_mut())
                {
                    output["sensitive"] = json!(false);
                }
                exit(0, &outputs.to_string(), "")
            }
            ("state", Some("list")) => self.state(&bucket, &prefix).map_or_else(
                || exit(1, "", "No state file was found!\n"),
                |state| exit(0, &addresses(&state), ""),
            ),
            _ => exit(1, "", &format!("Error: the double does not run {args:?}\n")),
        })
    }

    async fn spawn(&self, cmd: &Cmd, _log: &Path) -> anyhow::Result<String> {
        anyhow::bail!("the tofu double spawns nothing: {:?}", cmd.args)
    }
}
