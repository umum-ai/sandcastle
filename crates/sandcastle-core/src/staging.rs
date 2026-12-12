//! Staging handles and the `sandcastle-result/v1` block shared by all surfaces.

use std::collections::BTreeMap;
use std::time::Duration;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) use approval::encode_path;
pub use approval::{Approval, Approved, Component, Directory, RemoteModule};
pub use journal::{
    JOURNALS, Journal, Lease, Lock, Op, Pending, StackPin, Unlock, Unlocked, Untrusted,
    incarnation, journal_key,
};

mod approval;
mod journal;

/// The longest a `wait` may block.
pub const MAX_WAIT_SECONDS: u64 = 15 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Handle {
    pub name: String,
    pub seq: u64,
    /// The request id the command was recorded under: the one given, or
    /// the one the server made.
    pub request_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Converging,
    Ready,
    Failed,
    Destroyed,
    /// One or more infrastructure components need approval. This stops
    /// the run before build or apply and ends `wait` immediately. Approving
    /// the manifest in `approval` restarts the same seq.
    AwaitingApproval,
    /// The run stopped for human review. See `attention` for the cause.
    /// Only an approver can resume work with `unlock`, an update or a
    /// destroy. The reconciler leaves the staging alone even past expiry.
    /// This status ends `wait` immediately.
    NeedsAttention,
    /// A newer command replaced this seq. `wait` and the seq's reply can
    /// show this status. The current result in `get` and `list` never does.
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Pinned {
    /// The ref as asked: a branch, a commit SHA or `#<PR>` (an override
    /// only), or the default branch when none was given.
    pub requested: String,
    /// The commit SHA it resolved to at admission.
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StagingError {
    /// The step that failed, such as `start`, `trust`, `build`, `iac`,
    /// `apply`, `migrate`, `probe` or `destroy`.
    pub step: String,
    pub message: String,
    /// The end of the failing tool's output, at most 40 lines and 4 KiB; for
    /// a probe, the URL checked and what it last got. A diagnostic can
    /// stand in for missing tool output.
    pub excerpt: String,
    /// Links to the failing tool's full output.
    pub links: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ResultBlock {
    /// Always `sandcastle-result/v1`.
    pub version: String,
    pub name: String,
    pub seq: u64,
    pub status: Status,
    /// With `superseded`: the seq whose admission superseded this one (the
    /// next admitted seq), and every field below is empty. Otherwise null.
    pub superseded_by: Option<u64>,
    /// The issue or pull request (`owner/repo#N`) the command that created
    /// the staging's incarnation named (by comment, or given over MCP, REST
    /// or the CLI), which binds it until it is destroyed; null when none
    /// (and with `superseded`).
    pub basis: Option<String>,
    /// Service → requested ref and its SHA.
    pub composition: BTreeMap<String, Pinned>,
    /// Service → URL, from the stack's `sandcastle` output.
    pub urls: BTreeMap<String, String>,
    /// Phase → whole seconds it took (`resolve`, `build`, `iac`, `apply`,
    /// `migrate`, `probe`, `destroy`).
    pub phases: BTreeMap<String, u64>,
    /// Service → its image or asset bundle and the build that made it.
    pub builds: BTreeMap<String, ImageBuild>,
    pub error: Option<StagingError>,
    /// With `awaiting_approval`: what waits for an approver. Otherwise null.
    pub approval: Option<Approval>,
    /// With `needs_attention`: what a human must inspect. Otherwise null.
    pub attention: Option<Attention>,
    /// When the staging's create expires (its time plus `limits.ttl`), RFC3339 UTC.
    pub expires_at: String,
}

/// What to inspect when a seq needs attention. The cause determines which
/// fields are present. A lock has `lock`, while `outside_state` has
/// `resources` and `message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Attention {
    pub cause: Cause,
    /// With `lock`: the lock on the staging's `IaC` state that no dead
    /// execution of this staging left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<HeldLock>,
    /// With `outside_state`: each container labelled with the staging and
    /// the instance that its `IaC` state does not hold.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<Outside>,
    /// With `outside_state`: what a human does, replacing `<address>` in
    /// each `import` with the stack's resource address of that container.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The staging's `IaC` state is locked by another writer: an approver
    /// releases it with `unlock <name> <lock.id>` once its holder is done,
    /// or it is removed by hand and an approver sends an update or destroy.
    Lock,
    /// Containers labelled with the staging are outside its `IaC` state
    /// (a crash mid-apply can leave one): each is imported or removed by
    /// hand, and an approver sends an update or destroy.
    OutsideState,
}

/// A container outside a staging's `IaC` state (on Google Cloud, a Cloud
/// Run service).
///
/// It has its name, its full container id, and the command that imports it
/// into the staging's state when run in a POSIX shell with `<address>`
/// replaced: on the instance's host (local), or wherever the instance
/// settings and Google credentials are (gcp); and, where the adapter gives
/// one, the command that deletes it instead.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Outside {
    pub name: String,
    pub id: String,
    pub import: String,
    /// The alternative to the import: the command that deletes it (gcp).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete: Option<String>,
}

/// The placeholder of the resource address in an [`Outside::import`].
pub const ADDRESS: &str = "<address>";

impl Attention {
    /// The attention of containers outside the staging's state.
    #[must_use]
    pub fn outside(resources: Vec<Outside>) -> Self {
        Self {
            cause: Cause::OutsideState,
            lock: None,
            resources,
            message: Some(format!(
                "containers labelled with this staging are outside its IaC state: import each by running its `import` with {ADDRESS} replaced by the stack's resource address of that container, or remove it (its `delete`, where given); then an approver sends an update (or a destroy)"
            )),
        }
    }
}

/// A lock on a staging's `IaC` state, as a human sees it: its id (what
/// `unlock` takes) and its holder (an execution's id, or any text another
/// writer put there).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HeldLock {
    pub id: String,
    pub holder: String,
}

/// An image or asset bundle and the build that produced it. Reuse is
/// limited to the same staging incarnation, so `from` always names this
/// staging, even when the build ran in an earlier seq.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ImageBuild {
    /// What the stack runs: the image digest, which pins it; of an asset
    /// bundle, the artifact's digest, which it is pulled by.
    pub digest: String,
    /// Immutable registry reference of a published image or asset.
    /// A local `Buildx` image uses its Docker ID alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Built for this seq; else reused from an earlier build.
    pub built: bool,
    /// The staging and seq whose build made it.
    pub from: BuildRef,
    /// The build's full output, or a note that it was lost.
    pub link: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BuildRef {
    pub name: String,
    pub seq: u64,
}

/// What `destroy` answers: the handle of the admitted `down` (status
/// `converging`), or of a staging already destroyed (status `destroyed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DestroyHandle {
    pub name: String,
    pub seq: u64,
    pub status: Status,
    /// The request id the command was recorded under: the one given, or
    /// the one the server made.
    pub request_id: String,
}

/// One live staging, as `list` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Live {
    pub name: String,
    pub seq: u64,
    pub status: Status,
    /// The block's `approval`.
    pub approval: Option<Approval>,
    /// The block's `attention`.
    pub attention: Option<Attention>,
    pub expires_at: String,
    /// The block's `composition`: each service's ref as asked and its SHA.
    pub composition: BTreeMap<String, Pinned>,
    /// The block's `basis`: the issue or pull request the staging is bound
    /// to, or null.
    pub basis: Option<String>,
}

pub const RESULT_VERSION: &str = "sandcastle-result/v1";

impl ResultBlock {
    /// The block with its error's and its builds' links, recorded as paths,
    /// under `base` (the instance's `public_url`), as every surface answers
    /// them.
    #[must_use]
    pub fn under(mut self, base: &str) -> Self {
        if let Some(error) = &mut self.error {
            for link in &mut error.links {
                crate::logs::under(base, link);
            }
        }
        for image in self.builds.values_mut() {
            crate::logs::under(base, &mut image.link);
        }
        self
    }
}

impl Status {
    #[must_use]
    pub fn is_terminal(self) -> bool {
        self != Self::Converging
    }

    /// Converging, or waiting on a human: a newer command supersedes it.
    #[must_use]
    pub const fn waits(self) -> bool {
        matches!(
            self,
            Self::Converging | Self::AwaitingApproval | Self::NeedsAttention
        )
    }
}

/// A time since the epoch as RFC3339 UTC, `2026-12-07T10:00:00Z`, with the
/// fraction of a second (`…:00.5Z`) only when there is one; never rounded.
#[must_use]
pub fn rfc3339(t: Duration) -> String {
    let secs = t.as_secs();
    let fraction = match t.subsec_nanos() {
        0 => String::new(),
        n => format!(".{n:09}").trim_end_matches('0').to_owned(),
    };
    // Days to the civil date (H. Hinnant's `civil_from_days`).
    let z = (secs / 86_400).cast_signed() + 719_468;
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let s = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{fraction}Z",
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

/// The time since the epoch an RFC3339 timestamp names
/// (`2026-12-07T10:00:00.5Z`, `…+01:00`); `None` when it is not one.
#[must_use]
pub fn parse_rfc3339(text: &str) -> Option<Duration> {
    let (date, rest) = text.split_once(['T', 't'])?;
    let mut ymd = date.splitn(3, '-').map(|n| n.parse::<i64>().ok());
    let (year, month, day) = (ymd.next()??, ymd.next()??, ymd.next()??);
    let zone = rest.find(['Z', 'z', '+', '-'])?;
    let (time, offset) = rest.split_at(zone);
    let (hms, fraction) = time.split_once('.').unwrap_or((time, ""));
    let mut hms = hms.splitn(3, ':').map(|n| n.parse::<i64>().ok());
    let (h, m, sec) = (hms.next()??, hms.next()??, hms.next()??);
    let offset = match offset.split_at(1) {
        ("Z" | "z", "") => 0,
        (sign, hm) => {
            let (oh, om) = hm.split_once(':')?;
            let minutes = oh.parse::<i64>().ok()? * 60 + om.parse::<i64>().ok()?;
            if sign == "-" {
                -minutes * 60
            } else {
                minutes * 60
            }
        }
    };
    // The civil date to days (H. Hinnant's `days_from_civil`).
    let y = year - i64::from(month <= 2);
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + m * 60 + sec - offset;
    let nanos = format!("{fraction:0<9}").get(..9)?.parse::<u32>().ok()?;
    Some(Duration::new(u64::try_from(secs).ok()?, nanos))
}

/// A staging name matches `[a-z][a-z0-9-]*`, 2–29 characters.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    (2..=29).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

#[cfg(test)]
mod tests {
    use super::{Duration, parse_rfc3339, rfc3339, valid_name};

    #[test]
    fn times_are_rfc3339_utc() {
        let at = Duration::from_secs;
        assert_eq!(rfc3339(at(0)), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(at(951_782_400)), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(at(1_800_000_000)), "2027-01-15T08:00:00Z");
        assert_eq!(rfc3339(at(4_102_444_799)), "2099-12-31T23:59:59Z");
        assert_eq!(
            rfc3339(Duration::from_millis(1_800_000_120_500)),
            "2027-01-15T08:02:00.5Z"
        );
        assert_eq!(
            rfc3339(Duration::new(0, 1)),
            "1970-01-01T00:00:00.000000001Z"
        );
    }

    #[test]
    fn rfc3339_times_parse_back() {
        for t in [0, 951_782_400, 1_800_000_000, 4_102_444_799] {
            let t = Duration::from_secs(t);
            assert_eq!(parse_rfc3339(&rfc3339(t)), Some(t));
        }
        let half = Duration::from_millis(1_800_000_120_500);
        assert_eq!(parse_rfc3339("2027-01-15T08:02:00.5Z"), Some(half));
        assert_eq!(
            parse_rfc3339("2027-01-15T09:02:00.500000000+01:00"),
            Some(half)
        );
        assert_eq!(parse_rfc3339("2027-01-15 08:02:00Z"), None);
    }

    #[test]
    fn staging_names_start_with_a_lowercase_letter_and_use_2_to_29_characters() {
        for ok in ["ab", "api-76", "a-", &"a".repeat(29)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["a", "1a", "-a", "Api", "a_b", "", &"a".repeat(30)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }
}
