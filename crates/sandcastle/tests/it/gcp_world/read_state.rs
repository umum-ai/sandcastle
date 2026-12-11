//! The shared states of the stand (`cloud.gcp.read_state`): the states its
//! settings list, configs reading them, and the fixture states themselves
//! in the storage double.

use serde_json::{Value, json};

use super::{CONFIG, Stand};

/// The bucket of the shared states, no bucket of the instance's.
pub const SHARED: &str = "shared-states";
/// Two listed states of [`SHARED`].
pub const FOUNDATION: &str = "gs://shared-states/foundation";
pub const NETWORK: &str = "gs://shared-states/network";
/// Listed, its prefix holding what a URL escapes: a space, which the path of
/// an object's name takes as `%20` alone, and a plus, which is a plus there.
pub const SPACED: &str = "gs://shared-states/team one/net+work";
/// Listed, and in buckets the instance writes: the stagings' state's, the
/// Store's.
pub const IN_STATE: &str = "gs://state/foundation";
pub const IN_STORE: &str = "gs://store/foundation";
/// Not listed.
pub const UNLISTED: &str = "gs://elsewhere/foundation";

/// What the stand's settings list.
pub const LISTED: [&str; 5] = [FOUNDATION, NETWORK, SPACED, IN_STATE, IN_STORE];

/// A value of the fixtures that nothing Sandcastle writes may hold.
pub const DISTINCT: &str = "gcp-fixture-4d1e-never-written";

/// The branch of the control repository whose config ([`problematic`]) a
/// walk makes the default to pend it.
pub const READ_STATE: &str = "read-state";

/// [`CONFIG`] reading `sources`.
pub fn reading(sources: &[&str]) -> String {
    let list = sources.join(", ");
    CONFIG.replace("limits:", &format!("read_state: [{list}]\nlimits:"))
}

/// [`CONFIG`] reading a source of each problem and two with none.
pub fn problematic() -> String {
    reading(&[UNLISTED, IN_STATE, IN_STORE, NETWORK, FOUNDATION, SPACED])
}

/// The object of the `gcs` backend's state of `source`.
pub fn object(source: &str) -> (String, String) {
    let (bucket, prefix) = source
        .strip_prefix("gs://")
        .unwrap()
        .split_once('/')
        .unwrap();
    (bucket.into(), format!("{prefix}/default.tfstate"))
}

/// A state of format version 4 with the output `greeting` (sensitive) set
/// to `value` and a resource holding [`DISTINCT`].
pub fn state(value: &str) -> Vec<u8> {
    let state = json!({
        "version": 4, "terraform_version": "1.13.11", "serial": 3, "lineage": "shared",
        "outputs": {"greeting": {"value": value, "type": "string", "sensitive": true}},
        "resources": [{"mode": "managed", "type": "null_resource", "name": "kept",
            "instances": [{"attributes": {"id": DISTINCT}}]}],
    });
    serde_json::to_vec(&state).unwrap()
}

impl Stand {
    /// Writes the state of `source` with the output `greeting` `value`.
    pub fn share(&self, source: &str, value: &str) {
        let (bucket, name) = object(source);
        self.google.put(&bucket, &name, &state(value), None);
    }

    /// The outputs of the state of `source` as the double holds it.
    pub fn shared_outputs(&self, source: &str) -> Value {
        let (bucket, name) = object(source);
        let (_, bytes) = self.google.object(&bucket, &name).unwrap();
        serde_json::from_slice::<Value>(&bytes).unwrap()["outputs"].clone()
    }
}
