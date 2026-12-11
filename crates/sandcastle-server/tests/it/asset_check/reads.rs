//! The three reads of an execution at the registry (the check, a tag and
//! the download of a bundle), and the last two after a fault: one is asked
//! again and the create goes on as without it; used up, the failure is the
//! step's, and the claim of a push whose fate is unknown stays.

use super::*;

/// A read the create of `aa` makes at the registry, once.
#[derive(Clone, Copy, Debug)]
pub(super) enum Read {
    Check,
    /// The tag of the build's attempt, read when the push got no answer.
    Tag,
    Bundle,
}

impl Read {
    pub(super) const ALL: [Self; 3] = [Self::Check, Self::Tag, Self::Bundle];

    /// Those of its kind the registry double was asked.
    pub(super) fn of(self, h: &Harness) -> &Checks {
        match self {
            Self::Check => &h.registry.checks,
            Self::Tag => &h.registry.finds,
            Self::Bundle => &h.registry.downloads,
        }
    }

    /// Makes the next create come to it.
    pub(super) fn arrange(self, h: &Harness) {
        if matches!(self, Self::Tag) {
            *h.registry.push_error.lock().unwrap() = Some(PushError::Lost);
        }
    }

    /// It failed `result` at its step: what its message says.
    pub(super) fn failed(self, result: ResultBlock, digest: &str) -> String {
        assert_eq!(result.status, Status::Failed, "{self:?}");
        let error = result.error.unwrap();
        let (step, what) = match self {
            Self::Check => ("build", format!("checking {}", reference(digest))),
            Self::Tag => (
                "build",
                format!("reading the tag {REGISTRY}/sandcastle/test-i/aa-1:"),
            ),
            Self::Bundle => ("iac", format!("pulling {}", reference(digest))),
        };
        assert_eq!(error.step, step, "{self:?}");
        assert!(error.message.contains(&what), "{}", error.message);
        error.message
    }
}

#[tokio::test]
async fn a_fault_of_the_tag_or_of_the_download_is_asked_again_and_the_create_is_ready() {
    for (read, fault) in [
        (Read::Tag, Fault::Status(503)),
        (Read::Bundle, Fault::Reset),
    ] {
        let h = harness();
        read.arrange(&h);
        read.of(&h).meet(&[fault]);
        let result = create(&h).await;
        assert_eq!(result.status, Status::Ready, "{read:?}: {:?}", result.error);
        assert_eq!(began(read.of(&h), 0), [0, 5], "{read:?}");
        assert_eq!(made(&h), (1, 1), "{read:?}");
        assert_eq!(h.iac.applies.lock().unwrap().len(), 1, "{read:?}");
        assert_eq!(h.executor.starts().len(), 1, "{read:?}");
    }
}

/// The message tells what the push came to and how the read of its tag
/// ended; the push may have landed, so nothing is pushed again and the claim
/// stays for the next start.
#[tokio::test]
async fn a_tag_that_cannot_be_read_after_a_push_without_an_answer_keeps_the_claim() {
    let h = harness();
    Read::Tag.arrange(&h);
    h.registry.finds.always(Fault::Status(503));
    let message = Read::Tag.failed(create(&h).await, &pushed(&h));
    for said in [
        "connection closed before message completed",
        "asked 6 times",
        "answered 503",
    ] {
        assert!(message.contains(said), "{message}");
    }
    assert_eq!(made(&h), (1, 1));
    let index = index(&h);
    let claimed = index.values().any(|e| matches!(e, Entry::Claimed { .. }));
    assert!(claimed, "{index:#?}");
}

#[tokio::test]
async fn a_download_that_goes_on_failing_fails_the_step_iac_before_any_apply() {
    let h = harness();
    h.registry.downloads.always(Fault::Silent);
    let message = Read::Bundle.failed(create(&h).await, &pushed(&h));
    assert!(message.contains("nothing came for 20s"), "{message}");
    // three minutes from the first fault, 20 s into the first attempt
    assert_eq!(began(&h.registry.downloads, 0), [0, 25, 55, 95, 155]);
    assert!(h.iac.applies.lock().unwrap().is_empty());
}
