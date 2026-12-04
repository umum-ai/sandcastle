//! Running OpenTofu on a prepared working directory.

pub mod fake;
pub mod release;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

/// A failed IaC run: what failed and the last lines of the tool's output.
#[derive(Debug)]
pub struct Failure {
    pub message: String,
    pub excerpt: String,
    /// The failed run's whole output (empty where no tool ran).
    pub output: String,
}

#[derive(Clone)]
pub struct Tofu {
    binary: String,
    plugin_cache: PathBuf,
    /// Called with the subcommand (`init`, `apply`, …) and the pid of each
    /// tofu child once it runs, before it is waited for; and with `download`
    /// (no pid) while a release download is in flight.
    spawned: fn(&str, Option<u32>),
    /// A cached release: its version and cache directory, whose record the
    /// binary is checked against before every run of it.
    cached: Option<(String, PathBuf)>,
}

/// The default release source of an instance: the public OpenTofu releases.
/// A source is a base URL; a release's files are `<base>/v<version>/<file>`.
pub const PUBLIC_RELEASES: &str = "https://github.com/opentofu/opentofu/releases/download";

/// The release platform of this machine as OpenTofu names it (`linux_arm64`).
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        arch => arch,
    };
    format!("{os}_{arch}")
}

/// The archive of release `version` for this platform: `tofu_<V>_<platform>.tar.gz`.
pub fn archive_name(version: &str) -> String {
    format!("tofu_{version}_{}.tar.gz", platform())
}

/// The checksum file of release `version`: `tofu_<V>_SHA256SUMS`.
pub fn sums_name(version: &str) -> String {
    format!("tofu_{version}_SHA256SUMS")
}

/// The backend file [`Tofu::prepare`] writes into a stack directory.
pub const BACKEND_FILE: &str = "sandcastle_backend.tf.json";

const EXCERPT_LINES: usize = 30;

/// Failures of a shared Docker daemon that a later run does not meet: the
/// docker provider lists every image before it creates a container, and with
/// the containerd image store that list fails while another party (another
/// staging's build, a stack-down) loads or deletes an image: the daemon then
/// answers NotFound for a content digest. Every part must be in the excerpt.
const TRANSIENT: &[&str] = &["unable to list Docker images", "content digest"];
const APPLY_ATTEMPTS: u32 = 3;

fn transient(failure: &Failure) -> bool {
    TRANSIENT.iter().all(|t| failure.excerpt.contains(t))
}

/// The last `n` lines of a tool's output.
pub fn tail(output: &str, n: usize) -> String {
    let lines: Vec<&str> = output.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

impl Tofu {
    /// The binary is `SANDCASTLE_TOFU` (default `tofu` on PATH); providers come
    /// from one shared plugin cache, `TF_PLUGIN_CACHE_DIR` or
    /// `~/.cache/sandcastle/tofu-plugins`.
    pub fn from_env() -> std::io::Result<Tofu> {
        let binary = std::env::var("SANDCASTLE_TOFU").unwrap_or_else(|_| "tofu".into());
        let plugin_cache = match std::env::var_os("TF_PLUGIN_CACHE_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
                .join(".cache/sandcastle/tofu-plugins"),
        };
        std::fs::create_dir_all(&plugin_cache)?;
        Ok(Tofu {
            binary,
            plugin_cache,
            spawned: |_, _| {},
            cached: None,
        })
    }

    /// Calls `hook` with the subcommand and the pid of each tofu child once
    /// it runs, and with `download` while a release downloads (the kill
    /// points of fault injection).
    pub fn on_spawn(self, hook: fn(&str, Option<u32>)) -> Tofu {
        Tofu {
            spawned: hook,
            ..self
        }
    }

    /// The same runner with the cached release `version` of `dir`.
    fn cached(&self, version: &str, dir: PathBuf) -> Tofu {
        Tofu {
            binary: dir.join("tofu").to_string_lossy().into_owned(),
            plugin_cache: self.plugin_cache.clone(),
            spawned: self.spawned,
            cached: Some((version.into(), dir)),
        }
    }

    /// The executable path this runner spawns.
    pub fn path(&self) -> &str {
        &self.binary
    }

    /// A cached binary must still match its record: checked right before
    /// each spawn, so bytes changed after resolution never run.
    // shortcut: a change between this check and exec(2) is not seen; exec
    // from a sealed copy (memfd) if the cache is ever shared with untrusted writers.
    fn check(&self) -> Result<(), Failure> {
        match &self.cached {
            Some((version, dir)) => release::verify(dir).map_err(|cause| Failure {
                message: format!("tofu {version}: {cause}"),
                excerpt: String::new(),
                output: String::new(),
            }),
            None => Ok(()),
        }
    }

    /// The default binary's file name: what milestone 6 recorded in a bundle
    /// as its binary.
    pub fn name(&self) -> String {
        Path::new(&self.binary)
            .file_name()
            .map_or_else(|| self.binary.clone(), |n| n.to_string_lossy().into_owned())
    }

    /// The version the binary reports (`tofu version -json`).
    pub fn version(&self) -> Result<String, Failure> {
        self.check()?;
        let output = Command::new(&self.binary)
            .args(["version", "-json"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Failure {
                message: format!("cannot run {}: {e}", self.binary),
                excerpt: String::new(),
                output: String::new(),
            })?;
        let text = String::from_utf8_lossy(&output.stdout);
        serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["terraform_version"].as_str().map(String::from))
            .ok_or_else(|| Failure {
                message: format!("{} version -json reported no version", self.binary),
                excerpt: tail(&text, EXCERPT_LINES),
                output: text.to_string(),
            })
    }

    /// Writes the backend and the tfvars next to the stack's files in `dir`.
    pub fn prepare(
        dir: &Path,
        backend: &str,
        settings: &BTreeMap<String, String>,
        tfvars: &Value,
    ) -> std::io::Result<()> {
        let backend = json!({ "terraform": { "backend": { backend: settings } } });
        std::fs::write(dir.join(BACKEND_FILE), serde_json::to_vec_pretty(&backend)?)?;
        std::fs::write(
            dir.join("sandcastle.auto.tfvars.json"),
            serde_json::to_vec_pretty(tfvars)?,
        )
    }

    /// `init` + `apply`; returns the stack's `sandcastle` output. `ran` is
    /// set once a tofu child was spawned (also when the run then fails).
    pub fn apply(
        &self,
        dir: &Path,
        env: &BTreeMap<String, String>,
        ran: &mut bool,
    ) -> Result<Value, Failure> {
        self.run(dir, env, &["init", "-input=false"], ran)?;
        let mut attempt = 1;
        while let Err(failure) =
            self.run(dir, env, &["apply", "-auto-approve", "-input=false"], ran)
        {
            if attempt == APPLY_ATTEMPTS || !transient(&failure) {
                return Err(failure);
            }
            attempt += 1;
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        let output = self.run(dir, env, &["output", "-json", "sandcastle"], ran)?;
        serde_json::from_str(&output).map_err(|e| Failure {
            message: format!("the stack's `sandcastle` output is not JSON: {e}"),
            excerpt: tail(&output, EXCERPT_LINES),
            output: output.clone(),
        })
    }

    /// `init` + `destroy`; `ran` as for [`Tofu::apply`].
    pub fn destroy(
        &self,
        dir: &Path,
        env: &BTreeMap<String, String>,
        ran: &mut bool,
    ) -> Result<(), Failure> {
        self.run(dir, env, &["init", "-input=false"], ran)?;
        self.run(dir, env, &["destroy", "-auto-approve", "-input=false"], ran)?;
        Ok(())
    }

    fn run(
        &self,
        dir: &Path,
        env: &BTreeMap<String, String>,
        args: &[&str],
        ran: &mut bool,
    ) -> Result<String, Failure> {
        let cannot = |e: std::io::Error| Failure {
            message: format!("cannot run {}: {e}", self.binary),
            excerpt: String::new(),
            output: String::new(),
        };
        self.check()?;
        let child = Command::new(&self.binary)
            .arg(format!("-chdir={}", dir.display()))
            .arg(args[0])
            .arg("-no-color")
            .args(&args[1..])
            .envs(env.iter().filter(|(key, _)| key.starts_with("TF_VAR_")))
            .env("TF_PLUGIN_CACHE_DIR", &self.plugin_cache)
            .env("TF_IN_AUTOMATION", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(cannot)?;
        *ran = true;
        eprintln!("iac: running {} {}", self.binary, args[0]);
        (self.spawned)(args[0], Some(child.id()));
        let output = child.wait_with_output().map_err(cannot)?;
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        if output.status.success() {
            return Ok(stdout);
        }
        let all = format!("{stdout}{}", String::from_utf8_lossy(&output.stderr));
        Err(Failure {
            message: format!("tofu {} failed ({})", args[0], output.status),
            excerpt: tail(&all, EXCERPT_LINES),
            output: all,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tail_keeps_the_last_lines() {
        assert_eq!(super::tail("a\nb\nc\n", 2), "b\nc");
        assert_eq!(super::tail("a", 5), "a");
    }

    #[test]
    fn only_a_failed_image_list_is_transient() {
        let failure = |excerpt: &str| super::Failure {
            message: "tofu apply failed".into(),
            excerpt: excerpt.into(),
            output: excerpt.into(),
        };
        assert!(super::transient(&failure(
            "Error: Unable to create container with image sha256:93: unable to list Docker \
             images: Error response from daemon: rpc error: code = NotFound desc = content \
             digest sha256:1f: not found"
        )));
        assert!(!super::transient(&failure(
            "Error: Unable to create container with image sha256:93: unable to list Docker \
             images: Cannot connect to the Docker daemon"
        )));
        assert!(!super::transient(&failure(
            "Error: Conflict. The container name is already in use"
        )));
    }
}
