//! What the gate compares of two recordings: the kinds, and of each kind's
//! JSON records the form, every field's path with the types of its values.
//!
//! A key no field of the code has (one with a character other than a letter
//! or `_`: an id, a digest, a time, `owner/repo`) is data and reads `*`.
//! Any other key of a map (a service's or a root's name) is read as a field:
//! the scenario names the same ones each time.

use std::collections::{BTreeMap, BTreeSet};

use sandcastle_core::kinds::{self, Reader};
use serde_json::Value;

use super::tree::{Adapter, Files};

/// Each kind's fields, as `path: type`; a kind of bytes has none.
pub type Form = BTreeMap<&'static str, BTreeSet<String>>;

/// The command that makes the recording again.
const COMMAND: &str = "run `mise run record`";

/// Reads each of `records` with the type the code reads it with: their form,
/// or what cannot be read, by its key.
pub fn read(records: &Files) -> Result<Form, Vec<String>> {
    let (mut form, mut unread) = (Form::new(), Vec::new());
    for (key, value) in records {
        let Some(kind) = kinds::of(key) else {
            unread.push(format!("{key}: kinds.rs names no kind of it"));
            continue;
        };
        let parsed = match kind.reader {
            Reader::Core(read) => read(value),
            Reader::Gcp => sandcastle_gcp::records::read(key, value).map_err(|e| format!("{e:#}")),
            Reader::Bytes => Ok(()),
        };
        if let Err(e) = parsed {
            unread.push(format!("{key}: {e}"));
        }
        let fields = form.entry(kind.keys).or_default();
        if !matches!(kind.reader, Reader::Bytes)
            && let Ok(value) = serde_json::from_slice(value)
        {
            walk(&value, "", fields);
        }
    }
    if unread.is_empty() {
        Ok(form)
    } else {
        Err(unread)
    }
}

fn walk(value: &Value, path: &str, fields: &mut BTreeSet<String>) {
    let of = match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(items) => {
            for item in items {
                walk(item, &format!("{path}[]"), fields);
            }
            "array"
        }
        Value::Object(map) => {
            for (key, value) in map {
                let field = key.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_');
                let key = if field { key } else { "*" };
                walk(value, &format!("{path}.{key}"), fields);
            }
            "object"
        }
    };
    let path = if path.is_empty() { "." } else { path };
    fields.insert(format!("{path}: {of}"));
}

/// What tells what the code `writes` from the recording `recorded` of
/// `version` on `adapter`: one line each, naming the kind and the command.
pub fn differences(version: &str, adapter: Adapter, recorded: &Form, writes: &Form) -> Vec<String> {
    let at = format!("recorded/{version}/{}", adapter.name());
    let mut found = Vec::new();
    for kind in adapter.kinds().map(|k| k.keys) {
        let Some(was) = recorded.get(kind) else {
            found.push(format!(
                "{at} holds no record of the kind {kind}: {COMMAND}"
            ));
            continue;
        };
        let Some(is) = writes.get(kind) else {
            found.push(format!("the scenario writes no record of the kind {kind}"));
            continue;
        };
        for (fields, what) in [
            (is.difference(was), "the code writes, the recording lacks"),
            (
                was.difference(is),
                "the recording has, the code writes no more",
            ),
        ] {
            found.extend(fields.map(|f| format!("{at}, {kind}: {what} {f}: {COMMAND}")));
        }
    }
    found
}
