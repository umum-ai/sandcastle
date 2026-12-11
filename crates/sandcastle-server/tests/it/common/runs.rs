//! What only this crate's tests use of the `Harness`: its other starts, the
//! runs of `converge` and of the reconciler, and the MCP calls of a staging's life.

use std::sync::Arc;

use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use sandcastle_core::{
    again::SILENCE,
    ops::Converge,
    staging::{ResultBlock, Status},
    store::Store,
};
use serde_json::{Value, json};
use tower::ServiceExt;

use super::doubles::{INTERVAL, block};
use super::shared::{BASE, Harness, serve_config};

impl Harness {
    /// A fresh instance `test`: the config `config` (`{instance}` replaced)
    /// is the head of the control repository and nothing is approved (no
    /// `config/current`, nothing pending yet).
    pub fn fresh(config: &str) -> Self {
        let h = Self::with_config("test", Arc::default(), config);
        let current = sandcastle_core::control::CURRENT;
        let generation = h.store.get(current).unwrap().unwrap().generation;
        h.store.delete(current, generation).unwrap();
        h
    }

    /// The config `config` (`{instance}` replaced) pushed and made current,
    /// as if approved: the next admission and the executions started from
    /// now on run on it.
    pub fn reconfigure(&self, config: &str) {
        let config = config.replace("{instance}", &self.instance);
        serve_config(&self.github, &*self.store, &self.settings, &config);
    }

    /// The execution of the latest start, whatever its staging.
    pub fn converge(&self) -> Converge {
        let ids = self.executor.ids.lock().unwrap();
        self.converge_as(ids.last().expect("no execution was started"))
    }

    /// [`Harness::driven`], 20 s passing whenever the release source is
    /// silent.
    pub async fn through_silence<F: Future>(&self, run: F) -> F::Output {
        let silence = async {
            loop {
                self.clock.until_limited().await;
                self.clock.advance(SILENCE);
            }
        };
        tokio::select! {
            end = self.driven(run) => end,
            () = silence => unreachable!(),
        }
    }

    /// Runs the execution of the latest start of `name` until it reaches the
    /// fault-injection `point`, and kills it there, as SIGKILL would. Returns
    /// its id.
    pub async fn crash_at(&self, point: &str, name: &str, seq: u64) -> String {
        let id = self.executor.last(name);
        let reached = self.faults.arm(point);
        let converge = self.converge_as(&id);
        tokio::select! {
            biased;
            _ = reached => {}
            r = converge.run(name, seq) => panic!("{name} ran to its end before {point}: {r:?}"),
        }
        self.executor.kill(&id);
        id
    }

    /// The execution of the latest start of `name`, run as a task of its
    /// own (to its end; then its process is gone): its id and its task.
    pub fn spawn_run(
        &self,
        name: &str,
        seq: u64,
    ) -> (String, tokio::task::JoinHandle<anyhow::Result<ResultBlock>>) {
        let id = self.executor.last(name);
        let (converge, executor) = (self.converge_as(&id), self.executor.clone());
        let (name, dead) = (name.to_owned(), id.clone());
        let task = tokio::spawn(async move {
            let result = converge.run(&name, seq).await;
            executor.kill(&dead);
            result
        });
        (id, task)
    }

    /// Starts the background work `serve` runs (the receipts pass at its
    /// start, then the tick of receipts and expiry), on this harness's clock.
    pub fn serve_background(&self) -> tokio::task::JoinHandle<()> {
        let ops = self.ops.clone();
        tokio::spawn(async move { ops.background().await })
    }

    /// The router of a `serve` on the same Store, GitHub, Executor and clock
    /// with the harness's settings, the config `config` (`{instance}`
    /// replaced) made current for every `serve` of the Store, and the key
    /// `key`; its lines go to `said` too.
    pub fn router_with(&self, config: &str, key: &[u8]) -> Router {
        let config = config.replace("{instance}", &self.instance);
        serve_config(&self.github, &*self.store, &self.settings, &config);
        self.router_from(&self.settings, key)
    }

    /// With the background work sleeping: one interval passes, and the tick
    /// runs and sleeps again.
    pub async fn tick(&self) {
        self.clock.until_sleeping(1).await;
        self.advance(INTERVAL);
        self.clock.until_sleeping(1).await;
    }

    /// Creates a staging and runs its execution to `ready`.
    pub async fn ready(&self, name: &str, overrides: Value) -> ResultBlock {
        let handle = self.create(name, overrides).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        let result = self.run(name, seq).await;
        assert_eq!(result.status, Status::Ready, "{:?}", result.error);
        result
    }

    /// Destroys a staging over MCP and runs the `down` to its end.
    pub async fn destroyed(&self, name: &str) -> ResultBlock {
        let handle = self.destroy(name).await.unwrap();
        let seq = handle["seq"].as_u64().unwrap();
        self.run(name, seq).await;
        block(self.wait(name, seq, 0).await.unwrap())
    }

    /// A create with a request id, over MCP.
    pub async fn create_with(
        &self,
        id: &str,
        name: &str,
        overrides: Value,
    ) -> Result<Value, String> {
        let arguments = json!({"name": name, "overrides": overrides, "request_id": id});
        self.call("create_staging", arguments).await
    }

    /// A destroy with a request id, over MCP.
    pub async fn destroy_with(&self, id: &str, name: &str) -> Result<Value, String> {
        let arguments = json!({"name": name, "request_id": id});
        self.call("destroy_staging", arguments).await
    }

    pub async fn destroy(&self, name: &str) -> Result<Value, String> {
        self.call("destroy_staging", json!({"name": name})).await
    }

    pub async fn list(&self) -> Result<Value, String> {
        self.call("list_stagings", json!({})).await
    }

    /// The current seq of a staging, from `get_staging`.
    pub async fn seq(&self, name: &str) -> u64 {
        block(self.get(name).await.unwrap()).seq
    }

    pub async fn wait(&self, name: &str, seq: u64, timeout: u64) -> Result<Value, String> {
        self.call(
            "wait_staging",
            json!({"name": name, "seq": seq, "timeout_seconds": timeout}),
        )
        .await
    }

    pub async fn logs(&self, name: &str, seq: u64) -> Result<Value, String> {
        self.call("get_staging_logs", json!({"name": name, "seq": seq}))
            .await
    }

    /// GETs a link without a token: its status, content type and body.
    pub async fn open(&self, link: &str) -> (u16, String, String) {
        let path = link
            .strip_prefix(BASE)
            .unwrap_or_else(|| panic!("{link} is not under {BASE}"));
        let request = Request::get(path).body(Body::empty()).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get("content-type")
            .map_or(String::new(), |v| v.to_str().unwrap().to_owned());
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            content_type,
            String::from_utf8(body.to_vec()).unwrap(),
        )
    }
}
