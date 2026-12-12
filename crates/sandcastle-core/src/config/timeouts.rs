//! The launcher's limits come from one approved configuration. Only an
//! omitted soft timeout can use the reserve. Explicit zero is invalid.

use std::time::Duration;

use serde::{Deserialize, Deserializer, de::Error};

use super::{Limits, duration};

pub(super) const RESERVE: Duration = Duration::from_mins(10);

pub(super) fn hard<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let value = duration(d).map_err(|e| D::Error::custom(format!("limits.hard_timeout: {e}")))?;
    if value > Duration::from_hours(168) {
        return Err(D::Error::custom("limits.hard_timeout must not exceed 168h"));
    }
    Ok(value)
}

pub(super) fn soft<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    duration(d).map_err(|e| D::Error::custom(format!("limits.soft_timeout: {e}")))
}

pub(super) fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Limits, D::Error> {
    let mut limits = Limits::deserialize(d)?;
    if limits.soft_timeout.is_zero() {
        limits.soft_timeout = limits.hard_timeout.saturating_sub(RESERVE);
        if limits.soft_timeout.is_zero() {
            return Err(D::Error::custom(
                "set limits.soft_timeout explicitly when limits.hard_timeout is 10m or less",
            ));
        }
    }
    if limits.soft_timeout >= limits.hard_timeout {
        return Err(D::Error::custom(
            "limits.soft_timeout must be less than limits.hard_timeout",
        ));
    }
    Ok(limits)
}
