//! What the `IaC` double does: its state files and locks, and its applies
//! and destroys on the Docker double.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    time::Duration,
};

use sandcastle_core::providers::{
    ApplyRequest, Logged, Probe, StackInputs, StackOutput, StateLock,
};
use serde_json::{Value, json};

use super::{Applied, FakeIac, effective_sources, files, lexical, relative, tool_failed};

impl FakeIac {
    pub(super) fn file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.tfstate"))
    }

    /// Writes the state of `name`: each resource by its address, with the
    /// id of its one instance.
    pub fn write_state(&self, name: &str, resources: &[(String, String)]) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.state_dir)?;
        let resources: Vec<Value> = resources
            .iter()
            .map(|(address, id)| {
                let mut parts: Vec<&str> = address.split('.').collect();
                let (name, kind) = (parts.pop().unwrap(), parts.pop().unwrap());
                let mode = match parts.last() {
                    Some(&"data") => {
                        parts.pop();
                        "data"
                    }
                    _ => "managed",
                };
                let mut resource = json!({
                    "mode": mode,
                    "type": kind,
                    "name": name,
                    "provider": "provider[\"registry.opentofu.org/kreuzwerker/docker\"]",
                    "instances": [{"schema_version": 2, "attributes": {"id": id}, "sensitive_attributes": []}],
                });
                if !parts.is_empty() {
                    resource["module"] = json!(parts.join("."));
                }
                resource
            })
            .collect();
        let state = json!({
            "version": 4,
            "terraform_version": "1.13.11",
            "serial": 1,
            "lineage": "5ca1ab1e-0000-4000-8000-000000000000",
            "outputs": {},
            "resources": resources,
        });
        Ok(std::fs::write(self.file(name), state.to_string())?)
    }

    /// The resources the state of `name` holds: each address, with the id of
    /// its instance.
    pub fn resources(&self, name: &str) -> anyhow::Result<Vec<(String, String)>> {
        let text = match std::fs::read_to_string(self.file(name)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let state: Value = serde_json::from_str(&text)?;
        let resources = state["resources"].as_array().cloned().unwrap_or_default();
        Ok(resources
            .iter()
            .map(|r| {
                let mut address = Vec::new();
                if let Some(module) = r["module"].as_str() {
                    address.push(module.to_owned());
                }
                if r["mode"] == "data" {
                    address.push("data".into());
                }
                address.push(r["type"].as_str().unwrap().into());
                address.push(r["name"].as_str().unwrap().into());
                let id = r["instances"][0]["attributes"]["id"].as_str();
                (address.join("."), id.unwrap_or_default().to_owned())
            })
            .collect())
    }

    /// Takes the resource `address` out of the state of `name`, as `state
    /// rm` does: what it manages stays.
    pub fn state_rm(&self, name: &str, address: &str) {
        let mut resources = self.resources(name).unwrap();
        resources.retain(|(a, _)| a != address);
        self.write_state(name, &resources).unwrap();
    }

    fn container(request: &ApplyRequest, svc: &str) -> String {
        let instance = &request.env["TF_VAR_instance"];
        format!("sandcastle_{instance}_{}_{svc}", request.inputs.name)
    }

    fn init(&self, applied: &Applied) -> anyhow::Result<()> {
        let failed = format!("{} init failed", applied.binary);
        let invalid = self.invalid.lock().unwrap().clone();
        if let Some(sha) = invalid.filter(|sha| applied.module.contains(sha.as_str())) {
            return Err(tool_failed(
                &failed,
                format!(
                    "Initializing the backend...\nError: Invalid block definition in main.tf ({sha})\n"
                ),
            ));
        }
        let init = self.init.lock().unwrap().clone();
        init.map_or(Ok(()), |message| {
            Err(tool_failed(
                &failed,
                format!("Initializing provider plugins...\n{message}\n"),
            ))
        })
    }

    fn saw(request: &ApplyRequest, binary: &str) -> anyhow::Result<Applied> {
        use std::os::unix::fs::PermissionsExt;
        let mut files = BTreeMap::new();
        for entry in std::fs::read_dir(&request.dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                continue;
            }
            let exec = entry.metadata()?.permissions().mode() & 0o111 != 0;
            let name = entry.file_name().into_string().unwrap();
            files.insert(name, (std::fs::read(entry.path())?, exec));
        }
        // `init` loads each module a local source names, relative to the
        // calling module's directory as links resolve it (the binary
        // evaluates a module directory's links first); one not there fails
        // it.
        let mut modules = BTreeMap::new();
        let mut todo = vec![String::new()];
        let root = request.dir.canonicalize()?;
        while let Some(dir) = todo.pop() {
            let unreadable = |e: &dyn std::fmt::Display| {
                tool_failed(
                    &format!("{binary} init failed"),
                    format!(
                        "Error: Unreadable module directory\n\nThe directory {dir} does not exist or cannot be read: {e}\n"
                    ),
                )
            };
            let real = request
                .dir
                .join(&dir)
                .canonicalize()
                .map_err(|e| unreadable(&e))?;
            let found = self::files(&real).map_err(|e| unreadable(&e))?;
            let at = relative(&root, &real);
            for (label, source) in effective_sources(&found, binary)? {
                if source.starts_with("./") || source.starts_with("../") {
                    let called = lexical(&format!("{at}/{source}"));
                    if !modules.contains_key(&called) && !todo.contains(&called) {
                        todo.push(called);
                    }
                } else {
                    // init downloads any other source: the run has no network
                    return Err(tool_failed(
                        &format!("{binary} init failed"),
                        format!(
                            "Initializing modules...\n\nError: Failed to download module\n\nCould not download module \"{label}\" source code from \"{source}\": dial tcp: lookup github.com: no such host\n"
                        ),
                    ));
                }
            }
            if !dir.is_empty() {
                modules.insert(dir, found);
            }
        }
        // The stack reads each asset directory (an asset service's files are
        // uploaded into its container): one that is not there fails the run.
        let mut assets = BTreeMap::new();
        for (svc, dir) in &request.inputs.assets {
            let found = self::files(Path::new(dir))
                .map_err(|e| anyhow::anyhow!("Error: assets.{svc}: {dir}: {e}"))?;
            assets.insert(svc.clone(), found);
        }
        Ok(Applied {
            request: request.clone(),
            binary: binary.into(),
            module: std::fs::read_to_string(request.dir.join("main.tf"))?,
            files,
            modules,
            assets,
            read_state: (request.read_state.iter())
                .map(|p| std::fs::read(p).map_err(|e| e.to_string()))
                .collect(),
        })
    }

    /// Each file the root module reads with `file("<path>")`, relative to
    /// the directory the binary runs in (the request's), as it evaluates it:
    /// one that is not there fails the run.
    fn reads(applied: &Applied) -> anyhow::Result<()> {
        for (name, (text, _)) in &applied.files {
            let text = String::from_utf8_lossy(text);
            for path in text
                .split("file(\"")
                .skip(1)
                .filter_map(|t| t.split('"').next())
            {
                if !applied.request.dir.join(path).is_file() {
                    return Err(tool_failed(
                        &format!("{} apply failed", applied.binary),
                        format!(
                            "Error: Invalid function argument\n\n  on {name}:\n\nInvalid value for \"path\" parameter: no file exists at \"{path}\"; this function works only with files that are distributed as part of the configuration source code, so if this file will be created by a resource in this configuration you must instead obtain this result from an attribute of that resource.\n"
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Which binary the request's executable is, as its first line says
    /// (`tofu` when it says none): what its messages name.
    fn which(request: &ApplyRequest) -> String {
        let text = std::fs::read_to_string(&request.binary).unwrap_or_default();
        let first = text.split(' ').next().unwrap_or_default();
        match first {
            "terraform" => "terraform".into(),
            _ => "tofu".into(),
        }
    }

    /// Starts the executable `binary`, as a launcher does: recorded, and an
    /// error when the machine has none of that name. Returns which binary it
    /// is (`tofu`, `terraform`) and its version.
    pub(super) fn invoke(&self, binary: &str) -> anyhow::Result<(String, String)> {
        self.invoked.lock().unwrap().push(binary.into());
        let text = std::fs::read_to_string(binary).unwrap_or_default();
        let first = text.lines().next().and_then(|l| l.split_once(' '));
        let found = first.filter(|(which, _)| ["tofu", "terraform"].contains(which));
        found
            .map(|(which, version)| (which.to_owned(), version.to_owned()))
            .ok_or_else(|| {
                anyhow::anyhow!("spawning {binary}: No such file or directory (os error 2)")
            })
    }

    /// The addresses the state of `name` holds.
    pub fn addresses(&self, name: &str) -> anyhow::Result<Vec<String>> {
        Ok(self.resources(name)?.into_iter().map(|(a, _)| a).collect())
    }

    /// Writes the record of `name` for `holder` at the next generation,
    /// over any record there (as a person writing it by hand may).
    pub fn take(&self, name: &str, holder: &str) -> StateLock {
        let id = format!("lock-{}", *self.generations.lock().unwrap() + 1);
        self.write_lock(name, &id, holder)
    }

    /// Writes the record of `name` with `id` and `holder` at the next
    /// generation, over any record there.
    pub fn write_lock(&self, name: &str, id: &str, holder: &str) -> StateLock {
        let mut generations = self.generations.lock().unwrap();
        *generations += 1;
        let lock = StateLock {
            id: id.into(),
            generation: *generations,
            holder: holder.into(),
        };
        self.locks.lock().unwrap().insert(name.into(), lock.clone());
        drop(generations);
        lock
    }

    /// The apply.
    pub async fn apply_as(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        self.gates.pass("apply", &request.inputs.name).await;
        let (binary, _) = self.invoke(&request.binary)?;
        let saw = Self::saw(request, &binary)?;
        self.applies.lock().unwrap().push(saw.clone());
        self.init(&saw)?;
        Self::reads(&saw)?;
        self.locked_apply(request).await
    }

    /// The image a service runs. An asset service runs a static server of
    /// its uploaded files, which answers its page.
    fn service_image(
        &self,
        inputs: &StackInputs,
        svc: &str,
        container: &str,
    ) -> anyhow::Result<String> {
        let Some(dir) = inputs.assets.get(svc) else {
            return Ok(inputs.images[svc].clone());
        };
        let page = std::fs::read_to_string(Path::new(dir).join("index.html"))?;
        let image = format!("static/{container}");
        self.docker.load(&image, &page);
        Ok(image)
    }

    async fn locked_apply(&self, request: &ApplyRequest) -> anyhow::Result<Logged<StackOutput>> {
        self.clock.advance(Duration::from_secs(7));
        let inputs = &request.inputs;
        let instance = &request.env["TF_VAR_instance"];
        let mut state = self.resources(&inputs.name)?;
        let mut output = StackOutput::default();
        let mut log = String::from("Initializing provider plugins...\n");
        let mut add = |state: &mut Vec<(String, String)>,
                       address: String,
                       id: String|
         -> anyhow::Result<()> {
            writeln!(log, "{address}: Creation complete").unwrap();
            state.retain(|(a, _)| *a != address);
            state.push((address, id));
            self.write_state(&inputs.name, state)
        };
        let held = |state: &[(String, String)], address: &str| {
            state
                .iter()
                .find(|(a, _)| a == address)
                .map(|(_, id)| id.clone())
        };
        for (svc, sha) in &inputs.refs {
            let container = Self::container(request, svc);
            let address = format!("docker_container.{svc}");
            // the container the state holds is replaced: removed by its id
            if let Some(id) = held(&state, &address) {
                self.docker.remove_id(&id);
            }
            if held(&state, &address).is_none()
                && self.docker.has(&container, &inputs.name, instance)
            {
                writeln!(
                    log,
                    "Error: Unable to create container: Error response from daemon: Conflict. The container name \"/{container}\" is already in use"
                )
                .unwrap();
                return Err(tool_failed(
                    &format!("{} apply failed", Self::which(request)),
                    log,
                ));
            }
            let image = &self.service_image(inputs, svc, &container)?;
            let Some(url) = self
                .docker
                .run(&container, &inputs.name, instance, svc, sha, image)
            else {
                writeln!(
                    log,
                    "Error: Unable to create container: No such image: {image}"
                )
                .unwrap();
                return Err(tool_failed(
                    &format!("{} apply failed", Self::which(request)),
                    log,
                ));
            };
            if std::mem::take(&mut *self.unrecorded.lock().unwrap()) {
                // created, not yet in the state: an execution killed now
                // (`mid-apply`) leaves it outside
                tokio::task::yield_now().await;
            }
            add(&mut state, address, self.docker.id_of(&container))?;
            // The apply runs on: an execution killed now is killed mid-apply.
            tokio::task::yield_now().await;
            let failing = self.fail.lock().unwrap().clone();
            if let Some(message) = failing {
                writeln!(log, "{message}").unwrap();
                return Err(tool_failed(
                    &format!("{} apply failed", Self::which(request)),
                    log,
                ));
            }
            output.probes.push(Probe {
                url: format!("{url}/"),
                status: vec![200],
                contains: Some(
                    self.probe_contains
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap_or(sha)
                        .clone(),
                ),
                timeout: Duration::from_secs(30),
            });
            output.urls.insert(svc.clone(), url);
        }
        let jobs = self.jobs.lock().unwrap().clone();
        for job in jobs {
            let container = Self::container(request, &job);
            let address = format!("docker_container.{job}");
            if let Some(id) = held(&state, &address) {
                self.docker.remove_id(&id);
            }
            self.docker.create(&container, &inputs.name, instance);
            add(&mut state, address, self.docker.id_of(&container))?;
            output.migrate.push(container);
        }
        log.push_str("Apply complete!\n");
        Ok(Logged {
            value: output,
            output: log,
        })
    }

    /// The destroy.
    pub(super) async fn destroy_as(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        self.gates.pass("destroy", &request.inputs.name).await;
        let (binary, _) = self.invoke(&request.binary)?;
        let saw = Self::saw(request, &binary)?;
        self.destroys.lock().unwrap().push(saw.clone());
        self.init(&saw)?;
        self.locked_destroy(request).await
    }

    async fn locked_destroy(&self, request: &ApplyRequest) -> anyhow::Result<String> {
        // The destroy runs on: an execution killed now is killed mid-destroy.
        tokio::task::yield_now().await;
        let mut log = String::new();
        for (address, id) in self.resources(&request.inputs.name)? {
            if address.contains("docker_container.") {
                self.docker.remove_id(&id);
                writeln!(log, "{address}: Destruction complete").unwrap();
            }
        }
        let left: Vec<(String, String)> = self
            .leave
            .lock()
            .unwrap()
            .iter()
            .map(|a| (a.clone(), "data".into()))
            .collect();
        self.write_state(&request.inputs.name, &left)?;
        let failing = self.destroy_fails.lock().unwrap().clone();
        if let Some(message) = failing {
            writeln!(log, "{message}").unwrap();
            return Err(tool_failed(
                &format!("{} destroy failed", Self::which(request)),
                log,
            ));
        }
        log.push_str("Destroy complete!\n");
        Ok(log)
    }
}
