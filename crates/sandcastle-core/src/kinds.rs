//! The kinds of the Store's records, one list: the keys of each,
//! which adapter writes it and the type the code reads it with.
//!
//! The recorded data of a version (`engineering/release.md#upgrade-checks`) holds a record of
//! every kind its adapter writes, and the tests' Stores take no key of a kind
//! this list lacks: a new kind cannot be missed.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;

use crate::{
    builds, bundles, control, events, ops, receipts, reclaim, refresh, replies, roots,
    staging::Journal, sweep, trust,
};

/// One kind of record.
#[derive(Debug)]
pub struct Kind {
    /// The kind's keys, which are its name: each part between two `/` a word,
    /// or `<what>` for any one part.
    pub keys: &'static str,
    /// Whether only the Google Cloud adapter's instances write it.
    pub gcp: bool,
    pub reader: Reader,
}

/// How the current code reads a kind's records.
#[derive(Debug)]
pub enum Reader {
    /// With this type of the core's; an error says why it cannot.
    Core(fn(&[u8]) -> Result<(), String>),
    /// As bytes: a tool's output or file.
    Bytes,
    /// With a type of the Google Cloud adapter's own
    /// (`sandcastle_gcp::records`).
    Gcp,
}

/// Every kind, in the order of their keys.
pub const KINDS: &[Kind] = &[
    json::<builds::Entry>("builds/<incarnation>/<build key>"),
    json::<bundles::Bundle>("bundles/<incarnation>/<digest>"),
    json::<control::Record>(control::CURRENT),
    json::<events::EventLog>("events/<name>/<seq>"),
    json::<receipts::Receipt>("receipts/<request id>"),
    json::<Journal>("journal/<name>"),
    adapters("launches/<launch key>"),
    json::<BTreeMap<String, ops::Slot>>(ops::LIVE),
    bytes("logs/<name>/<seq>/<id>"),
    adapters("processes/<id>"),
    json::<reclaim::Reclaim>(reclaim::KEY),
    json::<refresh::Record>("refresh/<hash>"),
    on_gcp(json::<ops::Launched>(ops::REMOVER)),
    json::<replies::Reply>("replies/<comment or request>"),
    json::<roots::Admission>("roots/applies/<plan set>"),
    json::<roots::Drift>("roots/drift/<repository>"),
    json::<roots::RootLocks>("roots/holds/<repository>"),
    adapters("roots/launches/<launch key>"),
    json::<roots::RootPr>("roots/prs/<pull request>"),
    json::<roots::Outcomes>("roots/run/applies/<plan set>"),
    json::<roots::DriftOutput>("roots/run/drift-plans/<run>/<root>"),
    json::<roots::DriftRun>(roots::keys::DRIFT_RUN),
    bytes("roots/run/locks/<plan set>/<attempt>/<root>"),
    bytes("roots/run/logs/<run>/<seq>/<id>"),
    bytes("roots/run/plans/<plan set>/<attempt>/<root>"),
    json::<roots::RunRecord>("roots/run/runs/<plan set>"),
    json::<roots::PlanSet>("roots/run/sets/<plan set>"),
    on_gcp(json::<roots::Started>("roots/run/starts/<launch key>")),
    json::<sweep::Record>("sweep/<incarnation>/assets/<digest>"),
    json::<sweep::Blobs>("sweep/<incarnation>/blobs"),
    json::<sweep::Record>("sweep/<incarnation>/bundles/<digest>"),
    json::<sweep::Record>("sweep/<incarnation>/images/<id>"),
    json::<trust::Trust>("trust/<digest>"),
    json::<trust::DirApproved>("trust/dirs/<directory>"),
];

const fn json<T: DeserializeOwned>(keys: &'static str) -> Kind {
    Kind {
        reader: Reader::Core(|bytes| {
            let read = serde_json::from_slice::<T>(bytes);
            read.map(drop).map_err(|e| e.to_string())
        }),
        ..bytes(keys)
    }
}

const fn bytes(keys: &'static str) -> Kind {
    Kind {
        keys,
        gcp: false,
        reader: Reader::Bytes,
    }
}

const fn adapters(keys: &'static str) -> Kind {
    Kind {
        reader: Reader::Gcp,
        ..on_gcp(bytes(keys))
    }
}

const fn on_gcp(kind: Kind) -> Kind {
    Kind { gcp: true, ..kind }
}

impl Kind {
    /// Whether the key `key` is one of this kind's.
    #[must_use]
    pub fn names(&self, key: &str) -> bool {
        let (parts, given) = (self.keys.split('/'), key.split('/'));
        parts.clone().count() == given.clone().count()
            && parts
                .zip(given)
                .all(|(part, one)| part.starts_with('<') || part == one)
    }
}

/// The kind of the record `key`; `None` when the list names none.
#[must_use]
pub fn of(key: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|kind| kind.names(key))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{MemStore, Store};

    #[test]
    fn a_key_has_one_kind_at_most() {
        for (key, kind) in [
            ("trust/ab", Some("trust/<digest>")),
            ("trust/dirs/ab", Some("trust/dirs/<directory>")),
            ("sweep/demo-1/blobs", Some("sweep/<incarnation>/blobs")),
            ("live", Some("live")),
            ("alive", None),
            ("journal", None),
            ("journal/demo/1", None),
        ] {
            let named: Vec<_> = KINDS.iter().filter(|k| k.names(key)).collect();
            assert!(named.len() <= 1, "{key}: {named:?}");
            assert_eq!(of(key).map(|k| k.keys), kind, "{key}");
        }
    }

    #[test]
    #[should_panic(expected = "sandcastle-core/src/kinds.rs names no kind of the record novel/a")]
    fn the_tests_store_takes_no_record_of_a_kind_the_list_lacks() {
        let _ = MemStore::default().put("novel/a", b"", 0);
    }
}
