//! What a staging's run reads of Cloud Build, Artifact Registry, Secret
//! Manager and a shared state, over HTTP against the double: asked again
//! after a fault that may pass, inside a staging's run alone, and nothing
//! that makes or removes something sent twice.

use std::time::Duration;

use sandcastle_core::{
    again::{self, SILENCE},
    builds::Unread,
    clock::Clock as _,
    config::Output,
    providers::{Attempt, Builder as _, Secrets as _, SharedStates as _},
};
use sandcastle_gcp::{
    credentials::Credentials,
    double::faults::{Asked, BEGUN, Fault},
    read_state::{GcsStates, PERMISSIONS_DEADLINE, STATE_OBJECT},
};

use super::build::{Stand, stand_with};

const TOKEN_SECRET: &str = "sc-build-token";
const SHARED: &str = "gs://shared/network";
const VALUE: &str = "recognisable-value";
/// A fault that stays.
const EVER: usize = usize::MAX;
const DOWN: Fault = Fault::Status(503);

/// What makes or removes something, or mints a credential.
const CHANGES: [Asked; 5] = [
    Asked::CreateBuild,
    Asked::Mint,
    Asked::RegistryToken,
    Asked::AddVersion,
    Asked::DestroyVersion,
];

struct World {
    stand: Stand,
    states: GcsStates,
}

/// What [`World::reads`] got: the bundle's digest, as built and as found by
/// its attempt, its layer, the secret's value and the shared state.
#[derive(Debug, PartialEq)]
struct Got {
    digest: String,
    found: Attempt,
    layer: Vec<u8>,
    value: String,
    state: Vec<u8>,
}

impl World {
    /// The token secret holds a version whose token is dead and two young
    /// ones: two pages of the list.
    async fn new() -> Self {
        let stand = stand_with(Some(TOKEN_SECRET)).await;
        let google = &stand.google;
        google.secrets.clock(stand.clock.clone());
        google.iam.clock(stand.clock.clone());
        google.secrets.add("p", TOKEN_SECRET, "dead");
        stand.clock.advance(Duration::from_secs(3601));
        google.secrets.add("p", TOKEN_SECRET, "young");
        google.secrets.add("p", TOKEN_SECRET, "young");
        google.secrets.add("p", "demo-pkg", "never read");
        google.secrets.add("p", "demo-key", VALUE);
        (google.build).export("app", &[("index.html", "<p>site</p>")], &[]);
        let object = format!("network/{STATE_OBJECT}");
        google.put("shared", &object, b"{\"version\": 4}", None);
        let states = GcsStates {
            base: stand.base.clone(),
            listed: vec![SHARED.into()],
            state_bucket: "state".into(),
            written: Vec::new(),
            credentials: Credentials::metadata(&stand.base, stand.clock.clone()).into(),
            check: true,
            clock: stand.clock.clone(),
        };
        Self { stand, states }
    }

    fn meet(&self, asked: Asked, fault: Fault, times: usize) {
        self.stand.google.faults.meet(asked, fault, times);
    }

    fn times(&self, asked: Asked) -> usize {
        let all = self.stand.google.faults.asked().into_iter();
        all.filter(|a| *a == asked).count()
    }

    /// Every read named above, in the order of a run: an asset build with
    /// both kinds of build secrets, its attempt looked for, its bundle
    /// pulled, an env secret, a shared state.
    async fn reads(&self) -> anyhow::Result<Got> {
        let builder = &self.stand.builder;
        let mut request = self.stand.request("a1");
        request.output = Output::Assets;
        request.inc = "demo-1".into();
        request.destination = Some(builder.assets.destination("demo-1", "a1"));
        let sources = [("pkg", "demo-pkg"), ("token", "builder-access-token")];
        request.secrets = sources.map(|(i, s)| (i.into(), s.into())).into();
        let (digest, _) = builder.build(&request).await?;
        let found = builder.find("a1").await?;
        // as the core repeats the registry's own calls
        let pull = || builder.assets.pull("demo-1", &digest);
        let layer = again::download("pulling the bundle", pull).await?;
        Ok(Got {
            found,
            layer,
            value: builder.secrets.read("demo-key").await?,
            state: self.states.read(SHARED).await?,
            digest,
        })
    }

    /// `run` in a staging's run, with what [`World::drive`] does: what it
    /// gave, and how long it took.
    async fn ran<T>(
        &self,
        silent: Option<(Asked, Duration)>,
        run: impl Future<Output = T>,
    ) -> (T, Duration) {
        let clock = &self.stand.clock;
        let began = clock.now();
        tokio::select! {
            biased;
            ended = again::reading(clock.clone(), run) => (ended, clock.now().checked_sub(began).unwrap()),
            () = self.drive(silent) => unreachable!("it has no end"),
        }
    }

    /// Moves the clock by the limit of the request `silent`, which gets no
    /// answer, once it came, then a second at a time while the run sleeps.
    async fn drive(&self, silent: Option<(Asked, Duration)>) {
        let clock = &self.stand.clock;
        if let Some((asked, limit)) = silent {
            self.stand.google.faults.until(asked, 1).await;
            clock.until_limited().await;
            clock.advance(limit);
        }
        loop {
            clock.until_sleeping(1).await;
            clock.advance(Duration::from_secs(1));
        }
    }
}

/// The kinds of fault that may pass once per service, on one of its reads;
/// every other read one of them: the run gets what it gets without it, the
/// request is repeated once, within 5 s, and nothing else is sent twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_that_meets_one_passing_fault_is_asked_again_and_nothing_is_sent_twice() {
    let w = World::new().await;
    let (got, _) = w.ran(None, w.reads()).await;
    let got = got.unwrap();
    assert!(matches!(&got.found, Attempt::Finished { digest, .. } if *digest == got.digest));
    assert_eq!(got.value, VALUE);
    let sent = CHANGES.map(|c| w.times(c));
    // the dead version, the build's own at its end and again at its find
    assert_eq!(sent, [1, 1, 1, 1, 3]);

    let kinds = [DOWN, Fault::Status(429), Fault::Closed, Fault::Silent];
    let services = [Asked::Build, Asked::Blob, Asked::SecretValue, Asked::State];
    let each = services.into_iter().flat_map(|a| kinds.map(|k| (a, k)));
    let others = [
        (Asked::Secret, DOWN),
        (Asked::Versions, DOWN),
        (Asked::MoreVersions, DOWN),
        (Asked::Builds, DOWN),
        (Asked::Tag, DOWN),
        (Asked::Challenge, DOWN),
        (Asked::Manifest, DOWN),
        (Asked::Blob, Fault::Cut),
        (Asked::Permissions, DOWN),
    ];
    for (asked, fault) in each.chain(others) {
        let usual = w.times(asked);
        let w = World::new().await;
        w.meet(asked, fault, 1);
        let silent = matches!(fault, Fault::Silent);
        let (again, took) = w.ran(silent.then_some((asked, SILENCE)), w.reads()).await;
        assert_eq!(again.unwrap(), got, "{asked:?} {fault:?}");
        assert_eq!(w.times(asked), usual + 1, "{asked:?} {fault:?}");
        assert_eq!(CHANGES.map(|c| w.times(c)), sent, "{asked:?} {fault:?}");
        let pause = took
            .checked_sub(if silent { SILENCE } else { Duration::ZERO })
            .unwrap();
        assert!(pause <= Duration::from_secs(5), "{asked:?}: {took:?}");
    }
}

/// Repeats used up: the error names what was read, how often and the last
/// fault, and nothing a broken answer held; a build whose end or whose tag
/// could not be read stays unread, not failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_used_up_tells_what_was_asked_how_often_and_the_last_fault() {
    const BROKEN: &str = "error decoding response body";
    let tag = "reading the tag europe-west1-docker.pkg.dev/p/images/assets-demo-1:a1";
    let shared = "no answer to this identity's permissions on gs://shared";
    for (asked, fault, what, last) in [
        (
            Asked::Secret,
            DOWN,
            "asking Secret Manager for the secret demo-pkg",
            "answered 503",
        ),
        (
            Asked::Versions,
            DOWN,
            "listing the versions of the token secret",
            "answered 503",
        ),
        (
            Asked::Build,
            DOWN,
            "reading the Cloud Build build 00000001-",
            "answered 503",
        ),
        (Asked::Tag, DOWN, tag, "finding the tag a1"),
        (
            Asked::Builds,
            DOWN,
            "looking for the Cloud Build build of a1",
            "answered 503",
        ),
        (
            Asked::Blob,
            Fault::Cut,
            "pulling the bundle",
            "pulling europe-west1",
        ),
        (
            Asked::SecretValue,
            Fault::Cut,
            "asking Secret Manager for the secret demo-key",
            BROKEN,
        ),
        (
            Asked::Permissions,
            DOWN,
            shared,
            "Cloud Storage answered 503",
        ),
        (
            Asked::State,
            Fault::Cut,
            "downloading gs://shared/network",
            BROKEN,
        ),
    ] {
        let w = World::new().await;
        w.meet(asked, fault, EVER);
        let (ended, took) = w.ran(None, w.reads()).await;
        let e = ended.unwrap_err();
        let unread = matches!(asked, Asked::Build | Asked::Tag);
        assert_eq!(e.is::<Unread>(), unread, "{asked:?}: {e:#}");
        let e = format!("{e:#}");
        let times = e
            .split_once(what)
            .unwrap_or_else(|| panic!("{asked:?}: {e}"))
            .1;
        let told = format!("asked 6 times, the last time: {last}");
        assert!(times.contains(&told), "{asked:?}: {e}");
        assert!(!e.contains(BEGUN), "{asked:?}: {e}");
        assert_eq!(w.times(asked), 6, "{asked:?}");
        assert!(w.times(Asked::CreateBuild) <= 1 && w.times(Asked::Mint) <= 1);
        assert_eq!(took, Duration::from_secs(155), "{asked:?}");
    }
}

/// An answer that settles is acted on at once: a refusal, a success that is
/// not understood, an error of the process's own Google token.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_settled_answer_is_never_asked_again() {
    for (asked, fault) in [
        (Asked::GoogleToken, DOWN),
        (Asked::Secret, Fault::Status(403)),
        (Asked::Versions, Fault::Status(404)),
        (Asked::Build, Fault::Status(404)),
        (Asked::Build, Fault::Says(VALUE)),
        (Asked::Tag, Fault::Status(403)),
        (Asked::Builds, Fault::Status(400)),
        (Asked::Blob, Fault::Status(404)),
        (Asked::SecretValue, Fault::Status(404)),
        (Asked::Permissions, Fault::Status(403)),
        (Asked::Permissions, Fault::Says(VALUE)),
        (Asked::State, Fault::Status(404)),
    ] {
        let w = World::new().await;
        w.meet(asked, fault, EVER);
        let (ended, took) = w.ran(None, w.reads()).await;
        let e = format!("{:#}", ended.unwrap_err());
        assert_eq!(w.times(asked), 1, "{asked:?} {fault:?}: {e}");
        assert_eq!(took, Duration::ZERO, "{asked:?} {fault:?}: {e}");
    }
    // what may be a secret's value is not shown
    let w = World::new().await;
    w.meet(Asked::SecretValue, Fault::Says(VALUE), EVER);
    let e = format!("{:#}", w.ran(None, w.reads()).await.0.unwrap_err());
    assert!(!e.contains(VALUE), "{e}");
    assert_eq!(w.times(Asked::SecretValue), 1);
}

/// The mint of the registry's token is no read: its fault fails the read it
/// was for, and it is sent once. A kept one is minted anew past its end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mint_of_a_registry_token_is_sent_once() {
    for fault in [DOWN, Fault::Status(429), Fault::Closed, Fault::Silent] {
        let w = World::new().await;
        w.meet(Asked::RegistryToken, fault, EVER);
        let silent = matches!(fault, Fault::Silent).then_some((Asked::RegistryToken, SILENCE));
        let e = w.ran(silent, w.reads()).await.0.unwrap_err();
        assert!(e.is::<Unread>(), "{fault:?}: {e:#}");
        let e = format!("{e:#}");
        assert!(e.contains("the token service"), "{fault:?}: {e}");
        assert_eq!(w.times(Asked::RegistryToken), 1, "{fault:?}: {e}");
        assert_eq!(w.times(Asked::Tag), 0, "{fault:?}");
    }
    let w = World::new().await;
    let find = async || w.stand.builder.assets.find("demo-1", "none").await;
    let twice = async {
        assert_eq!(find().await.unwrap(), None);
        w.stand.clock.advance(Duration::from_hours(1));
        assert_eq!(find().await.unwrap(), None);
    };
    w.ran(None, twice).await;
    assert_eq!(w.times(Asked::RegistryToken), 2);
}

/// A token with 11 seconds left serves the read that begins with it, also
/// its repeat 5 seconds later; the next read begins with a new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_repeat_goes_with_the_registry_token_its_read_began_with() {
    for asked in [Asked::Tag, Asked::Manifest, Asked::Blob] {
        let w = World::new().await;
        let assets = &w.stand.builder.assets;
        let read = async |digest: &str| {
            if asked == Asked::Tag {
                let find = || assets.find("demo-1", "a1");
                again::read("the tag", find).await.unwrap();
            } else {
                let pull = || assets.pull("demo-1", digest);
                again::download("the bundle", pull).await.unwrap();
            }
        };
        let run = async {
            let digest = w.reads().await.unwrap().digest;
            let (tokens, reads) = (w.times(Asked::RegistryToken), w.times(asked));
            w.stand.clock.advance(Duration::from_secs(3600 - 11));
            w.meet(asked, DOWN, 1);
            read(&digest).await;
            assert_eq!(w.times(asked), reads + 2, "{asked:?}");
            assert_eq!(w.times(Asked::RegistryToken), tokens, "{asked:?}");
            read(&digest).await;
            assert_eq!(w.times(Asked::RegistryToken), tokens + 1, "{asked:?}");
        };
        w.ran(None, run).await;
    }
}

/// Outside a staging's run (a pass, an admission, a removal) each read is
/// one request, whatever it meets.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_a_stagings_run_a_read_is_one_request() {
    for asked in [
        Asked::Secret,
        Asked::Versions,
        Asked::Build,
        Asked::Tag,
        Asked::Builds,
        Asked::Blob,
        Asked::SecretValue,
        Asked::Permissions,
        Asked::State,
    ] {
        let w = World::new().await;
        w.meet(asked, DOWN, EVER);
        let e = format!("{:#}", w.reads().await.unwrap_err());
        assert!(e.contains("503"), "{asked:?}: {e}");
        assert_eq!(w.times(asked), 1, "{asked:?}: {e}");
    }
}

/// The fetch of the process's Google token, for the first read of each
/// service: its error settles the read, which sends nothing; its silence is
/// the attempt's, and the next one fetches it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_google_tokens_fetch_settles_a_read_when_it_fails_and_is_made_again_when_it_hangs() {
    for (asked, limit) in [
        (Asked::Builds, SILENCE),
        (Asked::SecretValue, SILENCE),
        (Asked::Permissions, PERMISSIONS_DEADLINE),
    ] {
        for (fault, silent) in [
            (DOWN, None),
            (Fault::Silent, Some((Asked::GoogleToken, limit))),
        ] {
            let w = World::new().await;
            w.meet(Asked::GoogleToken, fault, 1);
            let builder = &w.stand.builder;
            let read = async {
                match asked {
                    Asked::Builds => builder.find("a0").await.map(drop),
                    Asked::SecretValue => builder.secrets.read("demo-key").await.map(drop),
                    _ => w.states.read(SHARED).await.map(drop),
                }
            };
            let ended = w.ran(silent, read).await.0;
            let fetched = w.times(Asked::GoogleToken);
            if silent.is_some() {
                ended.unwrap();
                assert_eq!(fetched, 2, "{asked:?}");
            } else {
                let e = format!("{:#}", ended.unwrap_err());
                assert!(e.contains("an access token"), "{asked:?}: {e}");
                assert_eq!((fetched, w.times(asked)), (1, 0), "{asked:?}");
            }
        }
    }
}
