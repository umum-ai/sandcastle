//! The backend of the tofu double: its state and native lock in the storage
//! double, `init`, `import` and what a state holds.

use std::path::Path;

use sandcastle_core::process::Output;
use sandcastle_iac::gcs::BACKEND_FILE;
use serde_json::{Value, json};

use super::{TofuDouble, VERSION, exit};

impl TofuDouble {
    pub(super) fn init(&self, dir: &Path) -> Output {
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

    pub(super) fn state(&self, bucket: &str, prefix: &str) -> Option<Value> {
        let (_, bytes) = self
            .google
            .object(bucket, &format!("{prefix}/default.tfstate"))?;
        Some(serde_json::from_slice(&bytes).unwrap())
    }

    /// The native lock of `operation`, written only while absent.
    pub(super) fn native_lock(
        &self,
        bucket: &str,
        prefix: &str,
        operation: &str,
    ) -> Result<(), Output> {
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
    pub(super) fn state_mgr(&self, bucket: &str, prefix: &str) -> Result<(), Output> {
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

    /// `import <address> <id>`: the service `id` put in the state at
    /// `address`, under the backend's lock unless `-lock=false`.
    pub(super) fn import(&self, args: &[String], bucket: &str, prefix: &str) -> Output {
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
        let mut known = self.google.services.services();
        known.extend(self.google.run.jobs());
        let uid = known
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

/// The full names of the services and jobs a state holds.
pub(super) fn services(state: Option<&Value>) -> Vec<String> {
    let resources = state.and_then(|s| s["resources"].as_array().cloned());
    let instances = resources.into_iter().flatten().flat_map(|r| {
        let all = r["instances"].as_array().cloned().unwrap_or_default();
        all.into_iter()
    });
    instances
        .filter_map(|i| i["attributes"]["id"].as_str().map(str::to_owned))
        .collect()
}

/// The `uid`s of the services and jobs a state holds.
pub(super) fn uids(state: Option<&Value>) -> Vec<String> {
    let resources = state.and_then(|s| s["resources"].as_array().cloned());
    let instances = resources.into_iter().flatten().flat_map(|r| {
        let all = r["instances"].as_array().cloned().unwrap_or_default();
        all.into_iter()
    });
    instances
        .filter_map(|i| i["attributes"]["uid"].as_str().map(str::to_owned))
        .collect()
}

/// A state's addresses, as `state list` prints them.
pub(super) fn addresses(state: &Value) -> String {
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
