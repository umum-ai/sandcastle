//! The roots example's slow apply on the Google Cloud stand, whose runs see
//! no file of the host.
//!
//! - `GET /roots-wait?of=<id>` → a state document (version 4, what the `http`
//!   backend of `terraform_remote_state` reads) whose output `seconds` is how
//!   long the apply that made the resource `id` is to wait: 300 for the first
//!   id never seen while the slow apply is armed, which disarms it, else 0.
//!   Every id is remembered, so a plan of an unchanged root, which asks for
//!   the id it has, takes nothing. 400 for what is no such id. It asks for no
//!   credential: a root run has none
//! - `POST /_stand/roots-slow` (JSON `{"armed": true|false}`) arms it, or
//!   takes it back → `{"armed": …}`; 422 for another body
//!
//! Both are in memory, and in the kept state.

use std::{collections::BTreeSet, sync::Arc};

use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Repos, request::Params};

/// How long the slow apply waits, in seconds: long enough to interrupt it.
const SLOW: u32 = 300;

/// The slow apply armed, and the resources that asked.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub(super) struct Slow {
    armed: bool,
    seen: BTreeSet<String>,
}

impl Slow {
    /// The seconds the resource `id` waits; it is seen from now on.
    fn take(&mut self, id: &str) -> u32 {
        let new = self.seen.insert(id.to_owned());
        if new && std::mem::take(&mut self.armed) {
            SLOW
        } else {
            0
        }
    }
}

/// Whether `id` is one `terraform_data` gives: a UUID.
fn is_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit())
}

/// `GET /roots-wait`.
pub(super) async fn wait(
    State(repos): State<Arc<Repos>>,
    Query(params): Query<Params>,
) -> Response {
    let Some(id) = params.get("of").filter(|id| is_id(id)) else {
        return (StatusCode::BAD_REQUEST, "of=<the resource's id>\n").into_response();
    };
    let seconds = repos.slow.lock().unwrap().take(id);
    Json(json!({
        "version": 4,
        "terraform_version": "1.13.11",
        "serial": 1,
        "lineage": "sandcastle-stand-roots-wait",
        "outputs": {"seconds": {"value": seconds, "type": "number"}},
        "resources": [],
        "check_results": null,
    }))
    .into_response()
}

/// `POST /_stand/roots-slow`.
pub(super) async fn arm(State(repos): State<Arc<Repos>>, Json(body): Json<Value>) -> Response {
    let Some(armed) = body["armed"].as_bool() else {
        let message = json!({"message": "armed is true or false"});
        return (StatusCode::UNPROCESSABLE_ENTITY, Json(message)).into_response();
    };
    repos.slow.lock().unwrap().armed = armed;
    Json(json!({"armed": armed})).into_response()
}
