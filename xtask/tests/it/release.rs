//! The publication of a release on doubles of GitHub's releases and of the image registry: the whole
//! of it for the version's tag, nothing for another tag or a rehearsal, and its completion by a
//! second run wherever the first failed.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use xtask::archive;
use xtask::release::{BINARIES, IMAGES, Registry, Release, Releases, SUMS, publish};

const TAG: &str = "refs/tags/v1.2.3";
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

/// How the call that fails leaves the world.
#[derive(Debug, Clone, Copy)]
enum Failure {
    /// Nothing done.
    Refused,
    /// An upload cut short, whose asset GitHub keeps without a digest; nothing of another call.
    Partial,
    /// Done, its answer lost.
    AnswerLost,
}

/// GitHub and the registry at once, so that the order of their calls shows.
#[derive(Default)]
struct World {
    release: RefCell<Option<Release>>,
    /// The bytes of the assets that uploaded whole.
    bytes: RefCell<BTreeMap<String, Vec<u8>>>,
    /// The registry's images, by digest, and what its names are on.
    images: RefCell<Vec<String>>,
    names: RefCell<BTreeMap<String, String>>,
    /// The calls that write.
    calls: RefCell<Vec<String>>,
    /// The write that fails, counted from 0, and how.
    fails: Cell<Option<(usize, Failure)>>,
}

impl World {
    /// The write `call`, which `does` its work unless it is the one to fail, `cut` then what a cut
    /// one leaves.
    fn write(&self, call: &str, does: impl FnOnce(), cut: impl FnOnce()) -> Result<(), String> {
        let nth = self.calls.borrow().len();
        self.calls.borrow_mut().push(call.into());
        let failure = self.fails.get().filter(|(n, _)| *n == nth);
        match failure {
            None | Some((_, Failure::AnswerLost)) => does(),
            Some((_, Failure::Partial)) => cut(),
            Some((_, Failure::Refused)) => {}
        }
        failure.map_or(Ok(()), |_| Err(format!("{call} failed")))
    }

    fn asset(&self, name: &str, digest: String) {
        let mut release = self.release.borrow_mut();
        let release = release.as_mut().expect("an upload without a release");
        assert!(release.draft, "{name} uploaded to a published release");
        release.assets.insert(name.into(), digest);
    }

    /// A run on `git_ref` with the files of `dist`; its writes from the world's start of the run.
    fn run(&self, git_ref: &str, dist: &Path) -> (Result<String, String>, Vec<String>) {
        self.calls.borrow_mut().clear();
        let done = publish(git_ref, "1.2.3", COMMIT, dist, self, self);
        (done, self.calls.borrow().clone())
    }

    /// Holds that the release is published whole: every asset of `dist`, the checksums those of the
    /// assets, and both names on the index of the two images.
    fn whole(&self, dist: &Path) {
        let release = self.release.borrow().clone().expect("a release");
        assert!(!release.draft);
        let mut names: Vec<&str> = BINARIES.into_iter().chain([archive::NAME, SUMS]).collect();
        names.sort_unstable();
        assert!(release.assets.keys().eq(&names), "{release:?}");
        assert!(release.assets.values().all(|digest| !digest.is_empty()));
        for name in names {
            let expected = fs::read(dist.join(name)).unwrap();
            assert_eq!(self.bytes.borrow()[name], expected, "{name}");
        }
        let index = IMAGES.map(|image| fs::read_to_string(dist.join(image)).unwrap());
        let index = format!("index of {}", index.join(" "));
        let names = [("1.2.3", &index), (COMMIT, &index)];
        let names = names.map(|(name, on)| (name.to_owned(), on.clone()));
        assert_eq!(*self.names.borrow(), BTreeMap::from(names));
    }
}

impl Releases for World {
    fn find(&self, tag: &str) -> Result<Option<Release>, String> {
        assert_eq!(tag, "v1.2.3");
        Ok(self.release.borrow().clone())
    }

    fn draft(&self, tag: &str) -> Result<(), String> {
        let made = || {
            let mut release = self.release.borrow_mut();
            assert!(release.is_none(), "a second release of {tag}");
            *release = Some(Release {
                draft: true,
                assets: BTreeMap::new(),
            });
        };
        self.write(&format!("draft {tag}"), made, || ())
    }

    fn upload(&self, _tag: &str, file: &Path) -> Result<(), String> {
        let name = file.file_name().unwrap().to_str().unwrap();
        let bytes = fs::read(file).unwrap();
        let done = || {
            self.asset(name, digest(&bytes));
            self.bytes.borrow_mut().insert(name.into(), bytes.clone());
        };
        let cut = || self.asset(name, String::new());
        self.write(&format!("upload {name}"), done, cut)
    }

    fn publish(&self, tag: &str) -> Result<(), String> {
        let done = || self.release.borrow_mut().as_mut().unwrap().draft = false;
        self.write(&format!("publish {tag}"), done, || ())
    }
}

impl Registry for World {
    fn push(&self, file: &Path) -> Result<String, String> {
        let digest = fs::read_to_string(file).unwrap();
        let done = || self.images.borrow_mut().push(digest.clone());
        self.write(&format!("push {digest}"), done, || ())?;
        Ok(digest)
    }

    fn index(&self, name: &str, digests: &[String]) -> Result<(), String> {
        for digest in digests {
            assert!(self.images.borrow().contains(digest), "{digest} not pushed");
        }
        let index = format!("index of {}", digests.join(" "));
        let done = || drop(self.names.borrow_mut().insert(name.into(), index));
        self.write(&format!("name {name}"), done, || ())
    }

    fn digest(&self, name: &str) -> Result<Option<String>, String> {
        Ok(self.names.borrow().get(name).cloned())
    }
}

/// The digest of `bytes` as GitHub gives an asset's.
fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hex = Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |hex, b| format!("{hex}{b:02x}"));
    format!("sha256:{hex}")
}

/// What the builds of a run leave, each file's bytes of its name and `build`.
fn dist(build: &str) -> tempfile::TempDir {
    let dist = tempfile::tempdir().unwrap();
    for name in BINARIES.into_iter().chain([archive::NAME]).chain(IMAGES) {
        fs::write(dist.path().join(name), format!("{name}@{build}")).unwrap();
    }
    dist
}

/// The writes of a whole publication, in their order.
fn every_write() -> Vec<String> {
    let mut assets: Vec<&str> = BINARIES.into_iter().chain([archive::NAME, SUMS]).collect();
    assets.sort_unstable();
    let uploads = assets.iter().map(|name| format!("upload {name}"));
    let images = IMAGES.map(|image| format!("push {image}@one"));
    ["draft v1.2.3".to_owned()]
        .into_iter()
        .chain(uploads)
        .chain(images)
        .chain(["name 1.2.3".into(), format!("name {COMMIT}")])
        .chain(["publish v1.2.3".to_owned()])
        .collect()
}

#[test]
fn the_versions_tag_publishes_the_assets_and_the_image_under_both_names() {
    let (world, dist) = (World::default(), dist("one"));
    let (done, writes) = world.run(TAG, dist.path());
    assert!(done.unwrap().starts_with("published v1.2.3"));
    assert_eq!(writes, every_write());
    world.whole(dist.path());
    let sums = fs::read_to_string(dist.path().join(SUMS)).unwrap();
    let expected = BINARIES.into_iter().chain([archive::NAME]).map(|name| {
        let sum = digest(format!("{name}@one").as_bytes());
        format!("{}  {name}\n", &sum["sha256:".len()..])
    });
    assert_eq!(sums, expected.collect::<String>());
}

#[test]
fn another_versions_tag_publishes_nothing_and_says_both() {
    let (world, dist) = (World::default(), dist("one"));
    for tag in ["v1.2.4", "1.2.3", "v1.2.3-rc1"] {
        let (done, writes) = world.run(&format!("refs/tags/{tag}"), dist.path());
        let said = done.unwrap_err();
        assert!(said.contains(&format!("the tag is {tag} and the code's version is 1.2.3")));
        assert_eq!(writes, [] as [String; 0]);
    }
}

#[test]
fn a_rehearsal_publishes_nothing() {
    let (world, dist) = (World::default(), dist("one"));
    for branch in ["rehearsal/one", "main", "v1.2.3"] {
        let (done, writes) = world.run(&format!("refs/heads/{branch}"), dist.path());
        assert!(done.unwrap().ends_with("nothing is published"));
        assert_eq!(writes, [] as [String; 0]);
    }
    assert_eq!(*world.release.borrow(), None);
}

#[test]
fn a_build_that_lacks_a_file_publishes_nothing() {
    for name in BINARIES.into_iter().chain([archive::NAME]).chain(IMAGES) {
        for git_ref in [TAG, "refs/heads/rehearsal/one"] {
            let (world, dist) = (World::default(), dist("one"));
            fs::remove_file(dist.path().join(name)).unwrap();
            let (done, writes) = world.run(git_ref, dist.path());
            assert!(done.unwrap_err().contains(name));
            assert_eq!(writes, [] as [String; 0]);
        }
    }
}

/// Every write of a publication failing in each way: the release is published only whole, and a
/// second run completes it, with the first one's files (its publish job run again) or with others
/// (its builds run again).
#[test]
fn a_second_run_completes_a_release_wherever_the_first_failed() {
    let last = every_write().len() - 1;
    for (nth, call) in every_write().into_iter().enumerate() {
        for failure in [Failure::Refused, Failure::Partial, Failure::AnswerLost] {
            for build in ["one", "two"] {
                let (world, first) = (World::default(), dist("one"));
                world.fails.set(Some((nth, failure)));
                let (done, _) = world.run(TAG, first.path());
                assert_eq!(done, Err(format!("{call} failed")));
                let published = nth == last && matches!(failure, Failure::AnswerLost);
                let release = world.release.borrow().clone();
                assert_eq!(release.is_some_and(|r| !r.draft), published, "{call}");
                world.fails.set(None);
                let second = dist(build);
                let (done, writes) = world.run(TAG, second.path());
                done.unwrap();
                if published {
                    assert_eq!(writes, [] as [String; 0]);
                    world.whole(first.path());
                } else {
                    world.whole(second.path());
                }
            }
        }
    }
}

#[test]
fn a_second_run_keeps_the_assets_that_are_the_same() {
    let (world, dist) = (World::default(), dist("one"));
    let publication = every_write().len() - 1;
    world.fails.set(Some((publication, Failure::Refused)));
    world.run(TAG, dist.path()).0.unwrap_err();
    world.fails.set(None);
    // one binary built anew: it and the checksums go up again
    fs::write(dist.path().join(BINARIES[0]), "anew").unwrap();
    let (done, writes) = world.run(TAG, dist.path());
    done.unwrap();
    let uploads: Vec<_> = writes.iter().filter(|w| w.starts_with("upload")).collect();
    assert_eq!(
        uploads,
        [
            &format!("upload {SUMS}"),
            &format!("upload {}", BINARIES[0])
        ]
    );
    world.whole(dist.path());
}

#[test]
fn a_published_release_is_never_changed() {
    let (world, first) = (World::default(), dist("one"));
    world.run(TAG, first.path()).0.unwrap();
    let (done, writes) = world.run(TAG, dist("two").path());
    assert!(done.unwrap().ends_with("nothing changed"));
    assert_eq!(writes, [] as [String; 0]);
    world.whole(first.path());
    // published by hand before it was whole: said, and left as it is
    world.names.borrow_mut().remove(COMMIT);
    let (done, writes) = world.run(TAG, first.path());
    assert!(done.unwrap_err().contains("are not on one image"));
    assert_eq!(writes, [] as [String; 0]);
    let mut release = world.release.borrow_mut();
    release.as_mut().unwrap().assets.remove(SUMS);
    drop(release);
    let (done, writes) = world.run(TAG, first.path());
    assert!(
        done.unwrap_err()
            .contains("its asset SHA256SUMS is missing")
    );
    assert_eq!(writes, [] as [String; 0]);
}
