//! The harness's processes: an execution run in the test's process, a launch
//! stopped or lost, `serve` restarted, and other Ops on the same doubles.

use std::sync::Arc;

use axum::Router;
use sandcastle_core::{
    binaries::Binaries,
    config::Settings,
    ops::{Converge, Ops, Providers},
    providers::{GitHub, Secrets, SharedStates},
    staging::ResultBlock,
};
use sandcastle_local::{adapters::DockerRemnants, env_file::EnvFile, read_state::LocalStates};
use serde_json::Value;

use super::{APPROVER, DockerCli, Harness, IacAs, KEY, WEBHOOK_SECRET, saying};

impl Harness {
    /// The instance's env file of secrets, which every Ops and execution of
    /// the harness reads (absent until a test writes it).
    pub fn env_file(&self) -> std::path::PathBuf {
        self.data.path().join(ENV_FILE)
    }

    /// Writes the env file's lines `lines` (`NAME=value`), replacing it.
    pub fn write_env_file(&self, lines: &str) {
        std::fs::write(self.env_file(), lines).unwrap();
    }

    /// This instance with `sources` as its settings' `cloud.local.read_state`:
    /// `serve` and every execution started from now on.
    pub fn list_states(&mut self, sources: &[&str]) {
        let mut settings = (*self.settings).clone();
        let local = settings.cloud.local.as_mut().unwrap();
        local.read_state = sources.iter().map(|s| (*s).to_owned()).collect();
        self.settings = Arc::new(settings);
        self.restart();
    }

    /// The execution `id` the Executor double started, run in the test's
    /// process.
    pub fn converge_as(&self, id: &str) -> Converge {
        Converge {
            settings: self.settings.clone(),
            store: self.store.clone(),
            github: self.github.clone(),
            builder: self.build_with.clone(),
            registry: self.registry.clone(),
            iac: Arc::new(IacAs {
                iac: self.iac.clone(),
            }),
            binaries: Arc::new(Binaries {
                dir: self.data.path().join("iac"),
                source: self.settings.iac_releases.clone(),
                terraform_source: self.settings.terraform_releases.clone(),
                platform: "linux_amd64".into(),
                shipped: Some(self.shipped()),
                fetch: self.releases.clone(),
                clock: self.clock.clone(),
            }),
            jobs: self.jobs.clone(),
            secrets: env_secrets(self.data.path()),
            states: shared_states(&self.settings, self.data.path()),
            remnants: Arc::new(DockerRemnants {
                launcher: Arc::new(DockerCli {
                    docker: self.docker.clone(),
                }),
                binary: "docker".into(),
                instance: self.instance.clone(),
            }),
            prober: self.targets.clone(),
            clock: self.clock.clone(),
            work: self.work(),
            execution: id.into(),
            started: self.now(),
            soft_timeout: self
                .executor
                .limits
                .lock()
                .unwrap()
                .get(id)
                .cloned()
                .unwrap_or_default()
                .soft_timeout,
            launch: self.executor.key_of(id),
            renews: false,
            executor: self.executor.clone(),
            state: self.iac.clone(),
            faults: self.faults.clone(),
        }
    }

    /// Runs the execution of the latest start of `name` to its end; then its
    /// process is gone.
    pub async fn run(&self, name: &str, seq: u64) -> ResultBlock {
        let id = self.executor.last(name);
        let result = self.converge_as(&id).run(name, seq).await;
        self.executor.kill(&id);
        result.unwrap()
    }

    /// Runs `launch` (a command's admission or a reconciler pass) until it
    /// has launched an execution and before it records it, and stops it
    /// there for good (`after-launch`).
    pub async fn stop_after_launch<F: std::future::Future>(&self, launch: F) {
        let reached = self.faults.arm("after-launch");
        tokio::select! {
            biased;
            _ = reached => {}
            _ = launch => panic!("the launch was recorded before after-launch"),
        }
    }

    /// After [`Harness::stop_after_launch`]: its launcher (this `serve`) and
    /// the execution it launched of `name` die before either records it, as
    /// when `serve` is killed between the spawn and the rename of the launch
    /// record: the launch's mark stays, its record and its child are gone.
    pub fn lose_launch(&mut self, name: &str) {
        let journal = &self.store.dump()[&format!("journal/{name}")];
        let journal: Value = serde_json::from_slice(&journal.value).unwrap();
        assert_eq!(journal["lease"]["holder"], Value::Null, "{journal}");
        self.restart();
        self.executor
            .lose(journal["lease"]["key"].as_str().unwrap());
        self.executor.kill(&self.executor.last(name));
    }

    /// Runs `run` to its end, moving the clock a second on whenever a task
    /// sleeps on it (a waiting execution polls the Store on the clock).
    pub async fn driven<F: std::future::Future>(&self, run: F) -> F::Output {
        let mut run = std::pin::pin!(run);
        loop {
            tokio::select! {
                biased;
                out = &mut run => return out,
                () = self.clock.until_sleeping(1) => self.advance(1),
            }
        }
    }

    /// A new `serve` over the same Store, GitHub, Executor and clock: the
    /// harness's Ops and router are replaced, the old process is dead (its
    /// Ops live on only where a test kept them).
    pub fn restart(&mut self) {
        self.executor.kill(&self.ops.me);
        self.ops = Arc::new(self.new_ops());
        self.router = sandcastle_server::router(self.ops.clone(), KEY, None, Some(WEBHOOK_SECRET));
    }

    /// The router of a `serve` with the instance settings `settings`
    /// (`{instance}` replaced) and the key `key`, on the config current in
    /// the Store.
    pub fn settings_with(&self, settings: &str, key: &[u8]) -> Router {
        let settings = settings.replace("{instance}", &self.instance);
        let settings = Settings::from_yaml(&settings).unwrap();
        self.router_from(&settings, key)
    }

    pub fn router_from(&self, settings: &Settings, key: &[u8]) -> Router {
        self.router_on(settings, key, self.github.clone())
    }

    /// The same, its GitHub `github` (the fake GitHub's client).
    pub fn router_on(&self, settings: &Settings, key: &[u8], github: Arc<dyn GitHub>) -> Router {
        let ops = Ops::new(
            Providers {
                settings: Arc::new(settings.clone()),
                store: self.store.clone(),
                github,
                executor: self.executor.clone(),
                images: self.images.clone(),
                builder: self.build_with.clone(),
                registry: self.registry.clone(),
                state: self.iac.clone(),
                clock: self.clock.clone(),
            },
            self.executor.process(),
        );
        let ops = ops
            .with_documents(self.documents.clone())
            .with_comments(self.comments.clone())
            .with_approvers(vec![APPROVER.into()])
            .with_secrets(env_secrets(self.data.path()))
            .with_states(shared_states(settings, self.data.path()))
            .saying(saying(&self.said));
        sandcastle_server::router(Arc::new(ops), key, None, Some(WEBHOOK_SECRET))
    }

    /// Another `serve` (or `sandcastle reconcile`) on the same Store, GitHub,
    /// Executor and clock, with the same fault-injection points.
    pub fn new_ops(&self) -> Ops {
        let ops = Ops::new(
            Providers {
                settings: self.settings.clone(),
                store: self.store.clone(),
                github: self.github.clone(),
                executor: self.executor.clone(),
                images: self.images.clone(),
                builder: self.build_with.clone(),
                registry: self.registry.clone(),
                state: self.iac.clone(),
                clock: self.clock.clone(),
            },
            self.executor.process(),
        );
        ops.with_faults(self.faults.clone())
            .with_documents(self.documents.clone())
            .with_comments(self.comments.clone())
            .with_approvers(vec![APPROVER.into()])
            .with_secrets(env_secrets(self.data.path()))
            .with_states(shared_states(&self.settings, self.data.path()))
            .saying(saying(&self.said))
    }
}

/// The env file in the data directory `data`: the local adapter's secrets.
pub fn env_secrets(data: &std::path::Path) -> Arc<dyn Secrets> {
    Arc::new(EnvFile {
        path: data.join(ENV_FILE),
    })
}

/// The shared states of `settings` (`cloud.local.read_state`) on the
/// data directory `data`, whose `state/` is the stagings' state.
pub fn shared_states(settings: &Settings, data: &std::path::Path) -> Arc<dyn SharedStates> {
    let local = settings.cloud.local.as_ref();
    Arc::new(LocalStates {
        listed: local.map(|l| l.read_state.clone()).unwrap_or_default(),
        data: data.into(),
        state_dir: data.join("state"),
    })
}

/// The env file's name in the harness's data directory.
pub const ENV_FILE: &str = "secrets.env";
