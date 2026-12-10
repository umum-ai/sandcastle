//! The backend of a root's state as the roots' `tofu` double knows it: where
//! the state and its native lock are, what `init` writes down of it, and the
//! lock with its owner, as the `gcs` backend documents them.
//!
//! The lock is `<prefix>/default.tflock`, written only while absent, its
//! bytes the JSON of the tool's lock info; a refused one is answered with
//! that info, its `ID` the object's generation. A backend of another kind is
//! kept apart ([`Backend::bucket`]): no call of Cloud Storage reaches it.

use std::path::Path;

use sandcastle_gcp::double::Google;
use serde_json::{Value, json};

use super::tofu::VERSION;

pub struct Backend {
    pub kind: String,
    named: String,
    prefix: String,
}

/// The state `init` makes where there is none.
pub fn empty() -> Value {
    json!({"version": 4, "serial": 0, "applied": null})
}

/// What `name` is set to in `block`.
fn value(block: &str, name: &str) -> Option<String> {
    let (_, rest) = block.split_once(&format!("{name} = \""))?;
    Some(rest.split_once('"')?.0.to_owned())
}

impl Backend {
    /// The backend `code` declares.
    pub fn of(code: &str) -> Option<Self> {
        let (kind, block) = code.split_once("backend \"")?.1.split_once('"')?;
        Some(Self {
            kind: kind.into(),
            named: value(block, "bucket")?,
            prefix: value(block, "prefix").unwrap_or_default(),
        })
    }

    /// Where the double keeps its objects.
    pub fn bucket(&self) -> String {
        match self.kind.as_str() {
            "gcs" => self.named.clone(),
            kind => format!("{kind}.{}", self.named),
        }
    }

    /// The name of the object of `kind` (`tfstate`, `tflock`).
    pub fn object(&self, kind: &str) -> String {
        let name = format!("default.{kind}");
        if self.prefix.is_empty() {
            name
        } else {
            format!("{}/{name}", self.prefix)
        }
    }

    /// Writes the backend into the data directory `data`, as `init` does.
    pub fn write(&self, data: &Path) {
        let prefix = Some(&self.prefix).filter(|p| !p.is_empty());
        let config = json!({"bucket": self.named, "prefix": prefix, "credentials": null});
        let backend = json!({"type": self.kind, "config": config, "hash": 42});
        let written = json!({"version": 3, "terraform_version": VERSION, "backend": backend});
        std::fs::write(data.join("terraform.tfstate"), written.to_string()).unwrap();
    }

    pub fn state(&self, google: &Google) -> Option<Value> {
        let (_, state) = google.object(&self.bucket(), &self.object("tfstate"))?;
        Some(serde_json::from_slice(&state).unwrap())
    }

    pub fn save(&self, google: &Google, state: &Value) {
        let (bucket, name) = (self.bucket(), self.object("tfstate"));
        google.put(&bucket, &name, state.to_string().as_bytes(), None);
    }

    /// Takes the lock as `who` for `operation`: its generation, or what the
    /// tool says of the one there.
    pub fn lock(&self, google: &Google, who: &str, operation: &str) -> Result<u64, String> {
        let (bucket, name) = (self.bucket(), self.object("tflock"));
        let info = json!({
            "ID": "5d0c1c34-7a5e-4f5b-8f6e-2f1f4b1e7d10", "Operation": operation, "Info": "",
            "Who": who, "Version": VERSION, "Created": "2027-01-15T08:00:00Z", "Path": "",
        });
        let taken = google.put(&bucket, &name, info.to_string().as_bytes(), Some(0));
        taken.ok_or_else(|| {
            let path = format!("gs://{bucket}/{name}");
            let failed = format!(
                "writing {path:?} failed: googleapi: Error 412: At least one of the pre-conditions you \
                 specified did not hold., conditionNotMet\n"
            );
            let (generation, info) = google.object(&bucket, &name).unwrap();
            let Ok(info) = serde_json::from_slice::<Value>(&info) else {
                return failed;
            };
            let field = |name: &str| info[name].as_str().unwrap_or_default().to_owned();
            format!(
                "{failed}Lock Info:\n  ID:        {generation}\n  Path:      {path}\n  Operation: {}\n  \
                 Who:       {}\n  Version:   {}\n  Created:   {}\n  Info:      {}\n",
                field("Operation"),
                field("Who"),
                field("Version"),
                field("Created"),
                field("Info"),
            )
        })
    }

    /// Gives back the lock taken at `generation`, if it is still that one.
    pub fn unlock(&self, google: &Google, generation: u64) {
        let (bucket, name) = (self.bucket(), self.object("tflock"));
        if google.object(&bucket, &name).map(|(g, _)| g) == Some(generation) {
            google.remove(&bucket, &name);
        }
    }
}
