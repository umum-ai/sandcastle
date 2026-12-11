//! The adapter's own records in the Store (`Reader::Gcp` of
//! [`sandcastle_core::kinds`]), read with the types the adapter reads them
//! with.

use anyhow::Context;
use sandcastle_core::roots::{LaunchMark, keys::LAUNCHES};

use crate::{executor, process};

/// Reads `value`, the record `key`.
///
/// # Errors
///
/// When the record does not parse, or is none of the adapter's own.
pub fn read(key: &str, value: &[u8]) -> anyhow::Result<()> {
    let parsed = if key.starts_with(process::RECORDS) {
        serde_json::from_slice::<process::Record>(value).map(drop)
    } else if key.starts_with(LAUNCHES) {
        serde_json::from_slice::<executor::Record>(value)
            .and_then(|_| serde_json::from_slice::<LaunchMark>(value))
            .map(drop)
    } else if key.starts_with(executor::LAUNCHED) {
        serde_json::from_slice::<executor::Record>(value).map(drop)
    } else {
        anyhow::bail!("{key} is no record of the Google Cloud adapter's own");
    };
    parsed.with_context(|| key.to_owned())
}
