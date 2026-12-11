//! The reads of a migration, of a staging's remnants and of an execution's
//! life in a staging's run, over HTTP against the double: asked again after
//! a fault that may pass, what starts or removes something sent once, and a
//! failed migration's own failure kept whatever the reads after it meet.

use std::{sync::Arc, time::Duration};

use sandcastle_core::{
    again,
    clock::{Clock, ManualClock},
    providers::{Executor as _, Exit, JobRun, Jobs as _, Remnants as _},
};
use sandcastle_gcp::{
    Endpoints,
    credentials::Credentials,
    double::{
        Google,
        faults::{Asked, Fault},
        run::End,
    },
    executor::CloudRun,
    jobs::{CloudRunJobs, view},
    remnants::CloudRunServices,
    storage::GcsStore,
};

const PARENT: &str = "projects/p/locations/europe-west1";
const JOB: &str = "projects/p/locations/europe-west1/jobs/migrate";
const LABELS: [(&str, &str); 2] = [("sandcastle", "demo"), ("sandcastle-instance", "sc")];
/// A fault that stays.
const EVER: usize = usize::MAX;
const DOWN: Fault = Fault::Status(503);

struct World {
    google: Arc<Google>,
    clock: Arc<ManualClock>,
    jobs: CloudRunJobs,
    remnants: CloudRunServices,
    executor: CloudRun,
}

impl World {
    /// Its migration job's executions log two lines, read a page each, and
    /// end as `end` at once; `None`: the test ends them.
    async fn new(end: Option<End>) -> Self {
        let google = Arc::new(Google::default());
        (google.run).labelled_job(JOB, &LABELS, "deployer", Duration::ZERO, 1);
        let clock = Arc::new(ManualClock::new(Duration::from_hours(1)));
        google.run.clock(clock.clone());
        google.logging.clock(clock.clone());
        google.logging.view(&view("p", "sc"));
        google.logging.page(1);
        google.services.slow();
        let (weak, at) = (Arc::downgrade(&google), clock.now());
        google.run.on_run(move |ran| {
            let google = weak.upgrade().unwrap();
            for line in ["one", "two"] {
                google.logging.line("migrate", &ran.name, line, at);
            }
            if let Some(end) = end {
                google.run.end(&ran.name, end);
            }
        });
        let base = google.clone().serve().await;
        let credentials = Arc::new(Credentials::metadata(&base, clock.clone()));
        let (place, of) = (("p", "europe-west1"), ("sc", "deployer"));
        let apis = Endpoints::all(&base);
        Self {
            jobs: CloudRunJobs::new(&apis, place, "sc", credentials.clone(), clock.clone()),
            remnants: CloudRunServices::new(&base, place, of, credentials.clone(), clock.clone()),
            executor: CloudRun {
                base: base.clone(),
                job: JOB.into(),
                roots_job: format!("{PARENT}/jobs/roots"),
                reconcile_job: String::new(),
                settings: String::new(),
                credentials: credentials.clone(),
                store: Arc::new(GcsStore::new(&base, "store", credentials)),
                clock: clock.clone(),
                tokens: None,
            },
            google,
            clock,
        }
    }

    fn meet(&self, asked: Asked, fault: Fault, times: usize) {
        self.google.faults.meet(asked, fault, times);
    }

    fn times(&self, asked: Asked) -> usize {
        let all = self.google.faults.asked().into_iter();
        all.filter(|a| *a == asked).count()
    }

    /// The requests that came since the first `before`, but for tokens.
    fn since(&self, before: usize) -> Vec<Asked> {
        let all = self.google.faults.asked().into_iter().skip(before);
        all.filter(|a| *a != Asked::GoogleToken).collect()
    }

    /// `run` in a staging's run, the clock moved a second at a time while it
    /// sleeps, `tick` called before each move.
    async fn driven<T>(&self, run: impl Future<Output = T>, mut tick: impl FnMut()) -> T {
        let mut run = std::pin::pin!(again::reading(self.clock.clone(), run));
        loop {
            tokio::select! {
                biased;
                ended = &mut run => return ended,
                () = self.clock.until_sleeping(1) => {
                    tick();
                    self.clock.advance(Duration::from_secs(1));
                }
            }
        }
    }

    async fn migrated(&self) -> anyhow::Result<JobRun> {
        self.driven(self.jobs.run("demo", "migrate"), || {}).await
    }

    /// Moves the clock past the silence the request `asked` meets.
    async fn silence(&self, asked: Asked) {
        self.google.faults.until(asked, 1).await;
        self.clock.until_limited().await;
        self.clock.advance(again::SILENCE);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cloud_run_and_cloud_logging_are_asked_again_5s_after_each_kind_of_fault() {
    for asked in [Asked::Job, Asked::Entries] {
        for fault in [DOWN, Fault::Status(429), Fault::Closed, Fault::Silent] {
            let world = World::new(Some(End::Succeeded)).await;
            world.meet(asked, fault, 1);
            let began = world.clock.now();
            let (ran, waited) = if matches!(fault, Fault::Silent) {
                (tokio::join!(world.migrated(), world.silence(asked)).0, 25)
            } else {
                (world.migrated().await, 5)
            };
            let ran = ran.unwrap();
            assert_eq!(ran.exit, Exit::Code(0), "{asked:?} {fault:?}");
            assert!(ran.output.starts_with("one\ntwo\n"), "{}", ran.output);
            let waited = Duration::from_secs(waited);
            assert_eq!(
                world.clock.now().checked_sub(began).unwrap(),
                waited,
                "{asked:?} {fault:?}"
            );
            assert_eq!(world.times(Asked::RunJob), 1);
        }
    }
}

/// Each read of a migration that succeeds meets one fault, each page alone
/// asked again; the read right after the start is made once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_read_of_a_migration_is_repeated_alone_and_its_start_never() {
    use Asked::{Entries, Execution, Executions, Job, MoreEntries, MoreExecutions, RunJob};
    let world = World::new(Some(End::Succeeded)).await;
    world.google.run.page(1);
    for _ in 0..2 {
        world.migrated().await.unwrap();
    }
    let before = world.google.faults.asked().len();
    for asked in [
        Job,
        Executions,
        MoreExecutions,
        Execution,
        Entries,
        MoreEntries,
    ] {
        world.meet(asked, DOWN, 1);
    }
    let mut again = false;
    let run = world.jobs.run("demo", "migrate");
    let tick = || {
        // the job's read right before the start too
        if !again && world.since(before).contains(&Executions) {
            again = true;
            world.meet(Job, DOWN, 1);
        }
    };
    let ran = world.driven(run, tick).await.unwrap();
    assert_eq!(ran.exit, Exit::Code(0));
    let twice = |asked| [asked, asked];
    let expected = [
        &twice(Job)[..],
        &twice(Executions),
        &twice(MoreExecutions),
        &twice(Job),
        &[RunJob, Job],
        &twice(Execution),
        &twice(Entries),
        &twice(MoreEntries),
    ];
    assert_eq!(world.since(before), expected.concat());
}

/// The wait for the end goes on however long its reads fail, or stay
/// silent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_wait_for_an_executions_end_outlasts_any_fault_of_its_reads() {
    let world = World::new(Some(End::Succeeded)).await;
    world.meet(Asked::Execution, DOWN, 200);
    assert_eq!(world.migrated().await.unwrap().exit, Exit::Code(0));
    assert_eq!(world.times(Asked::Execution), 201);

    let world = World::new(Some(End::Succeeded)).await;
    world.meet(Asked::Execution, Fault::Silent, 1);
    let (ran, ()) = tokio::join!(world.migrated(), world.silence(Asked::Execution));
    assert_eq!(ran.unwrap().exit, Exit::Code(0));
    assert_eq!(world.times(Asked::Execution), 2);
}

/// Repeats used up, or an answer that settles: the migration fails naming
/// the read. A start without an answer is not sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_that_never_passes_is_named_and_a_refusal_is_final() {
    for (asked, what) in [
        (Asked::Job, "reading the Cloud Run job"),
        (Asked::Executions, "listing the executions of"),
        (Asked::Entries, "reading the output of the execution"),
    ] {
        for (status, times) in [(503, 6), (403, 1)] {
            let world = World::new(Some(End::Succeeded)).await;
            world.meet(asked, Fault::Status(status), EVER);
            let e = format!("{:#}", world.migrated().await.unwrap_err());
            assert!(e.contains(what) && e.contains(&status.to_string()), "{e}");
            assert_eq!(e.contains("asked 6 times"), times == 6, "{e}");
            assert_eq!(world.times(asked), times, "{e}");
            let started = usize::from(asked == Asked::Entries);
            assert_eq!(world.times(Asked::RunJob), started);
        }
    }
    for fault in [DOWN, Fault::Closed] {
        let world = World::new(Some(End::Succeeded)).await;
        world.meet(Asked::RunJob, fault, 1);
        world.migrated().await.unwrap_err();
        assert_eq!(world.times(Asked::RunJob), 1, "{fault:?}");
    }
}

/// A failed migration whose tasks and output meet one fault each ends as
/// without them. When the output never comes it keeps its code, and says
/// where the output is; when the tasks never do, it has no code, and says
/// why.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_migration_keeps_its_own_failure_whatever_the_reads_after_it_meet() {
    let failed = async |faults: &[(Asked, Fault, usize)]| {
        let world = World::new(Some(End::Exited(3))).await;
        for (asked, fault, times) in faults {
            world.meet(*asked, *fault, *times);
        }
        let ran = world.migrated().await.unwrap();
        (world, ran.exit, ran.output)
    };
    let (_, exit, output) = failed(&[]).await;
    assert_eq!(exit, Exit::Code(3));
    let reads = [Asked::Tasks, Asked::Entries, Asked::MoreEntries];
    let (_, again, same) = failed(&reads.map(|asked| (asked, DOWN, 1))).await;
    assert_eq!((again, same), (exit, output));

    let uri = "console.cloud.google.com/logs/viewer?execution=migrate-";
    for (fault, times) in [(DOWN, 5), (Fault::Status(403), 1)] {
        let (world, exit, output) = failed(&[(Asked::Entries, fault, EVER)]).await;
        assert_eq!(exit, Exit::Code(3));
        assert!(output.starts_with("None of its output could be read"));
        assert!(output.contains(uri), "{output}");
        assert_eq!(world.times(Asked::Entries), times, "{output}");
    }
    let (_, _, output) = failed(&[(Asked::MoreEntries, Fault::Status(403), EVER)]).await;
    assert!(output.starts_with("one\nNot all of its output"), "{output}");

    let (_, exit, output) = failed(&[(Asked::Tasks, DOWN, EVER)]).await;
    assert_eq!(exit, Exit::NoCode);
    let note = "one\ntwo\nIts exit code could not be read: reading the tasks of the execution";
    assert!(output.starts_with(note), "{output}");
    assert!(output.contains("asked 6 times"), "{output}");
}

/// Cloud Logging fails from 112 s after a failed execution's end, seen 1 s
/// late, its output growing: the reading at 116 s is the last request, as a
/// repeat would come after the 2 minutes; the lines read before are kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_repeat_begins_after_a_failed_executions_two_minutes() {
    let world = World::new(None).await;
    world.google.logging.page(1000);
    let began = world.clock.now();
    let at = |second| began + Duration::from_secs(second);
    let (mut asked, mut last) = (0, began);
    let tick = || {
        let now = world.clock.now();
        if now == began {
            let ran = world.google.run.executions().pop().unwrap().name;
            for second in 1..=200 {
                let line = format!("line {second}");
                (world.google.logging).line("migrate", &ran, &line, at(second));
            }
            world.google.run.end(&ran, End::Exited(3));
        }
        if now == at(112) {
            world.meet(Asked::Entries, DOWN, EVER);
        }
        if world.times(Asked::Entries) > asked {
            (asked, last) = (world.times(Asked::Entries), now);
        }
    };
    let ran = world.driven(world.jobs.run("demo", "migrate"), tick).await;
    let JobRun { exit, output } = ran.unwrap();
    assert_eq!(exit, Exit::Code(3));
    let end = output.lines().rev().take(3).collect::<Vec<_>>();
    assert!(end[1].starts_with("Not all of its output"), "{output}");
    assert_eq!(end[2], "line 111");
    assert_eq!((world.clock.now(), last, asked), (at(116), at(111), 23));
    assert_eq!(world.times(Asked::Entries), 24);
}

/// The listing of a staging's services and jobs, each page alone, the read
/// before a removal and those of its operation are asked again; its `DELETE`
/// is sent once, also when it has no answer. So is whether an execution
/// lives.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_reads_around_a_removal_are_repeated_and_the_delete_never() {
    use Asked::{Delete, Execution, Jobs, MoreServices, Operation, Service, Services};
    let world = World::new(None).await;
    let services = &world.google.services;
    services.page(1);
    for id in ["a", "b"] {
        let name = format!("{PARENT}/services/{id}");
        services.service(&name, &LABELS, "deployer", Duration::ZERO);
    }
    for asked in [Services, MoreServices, Jobs, Service, Operation, Execution] {
        world.meet(asked, DOWN, 1);
    }
    let found = world.driven(world.remnants.containers("demo"), || {}).await;
    let found = found.unwrap();
    assert_eq!(found.len(), 3, "two services and the job: {found:?}");
    let listed = [Services, Services, MoreServices, MoreServices, Jobs, Jobs];
    assert_eq!(world.since(0), listed);
    let removed = world.driven(world.remnants.remove(&found[0]), || {}).await;
    assert!(removed.unwrap());
    let removal = [Service, Service, Delete, Operation, Operation];
    assert_eq!(world.since(listed.len() + 1), removal);

    world.meet(Delete, Fault::Closed, 1);
    let removed = world.driven(world.remnants.remove(&found[1]), || {}).await;
    removed.unwrap_err();
    assert_eq!(world.times(Delete), 2, "one each");

    let lives = world.driven(world.executor.alive("migrate-gone"), || {});
    assert!(!lives.await.unwrap());
    assert_eq!(world.times(Execution), 2);
}

/// Outside a staging's run each is one request, its fault the error.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn outside_a_run_a_listing_and_the_question_whether_one_lives_are_asked_once() {
    let world = World::new(None).await;
    world.meet(Asked::Services, DOWN, 1);
    world.meet(Asked::Execution, DOWN, 1);
    let e = world.remnants.containers("demo").await.unwrap_err();
    assert!(format!("{e:#}").contains("503"), "{e:#}");
    let e = world.executor.alive("migrate-gone").await.unwrap_err();
    assert!(format!("{e:#}").contains("503"), "{e:#}");
    assert_eq!(world.since(0), [Asked::Services, Asked::Execution]);
}
