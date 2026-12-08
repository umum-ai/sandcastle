//! The Docker daemon double the `IaC` runner, the jobs, the remnant check,
//! the images and the targets share.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use sandcastle_core::{
    clock::{Clock, ManualClock},
    providers::{Image, Labelled},
};

/// A container of the Docker daemon double.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    /// Its full id, 64 lowercase hex, as `docker inspect` gives it: a new
    /// one for every container created.
    pub id: String,
    /// Its labels `sandcastle` and `sandcastle-instance`.
    pub staging: String,
    pub instance: String,
    pub service: String,
    /// What its page shows as `sha:` (the stack's `SANDCASTLE_SHA`).
    pub sha: String,
    /// The image reference it was created with (Docker's `Config.Image`).
    pub image: String,
    /// 0 for a container created stopped (a migration job), which publishes
    /// nothing.
    pub port: u16,
    /// When it was created, on the daemon's clock.
    pub created: Duration,
}

/// One Docker daemon: containers with labels, each publishing a port from
/// 49153 up that answers its page on `http://localhost:<port>/`.
#[derive(Default)]
pub struct FakeDocker {
    pub containers: Mutex<Vec<Container>>,
    ports: Mutex<u16>,
    created: Mutex<u64>,
    /// Service → a SHA its containers show instead of their own.
    pub shows: Mutex<BTreeMap<String, String>>,
    /// The daemon does not answer: listing its containers fails.
    pub down: Mutex<bool>,
    /// The images loaded: image ID → the greeting it answers with.
    pub images: Mutex<BTreeMap<String, String>>,
    /// Each tag and the image ID it names.
    pub tags: Mutex<BTreeMap<String, String>>,
    /// The `sandcastle-instance` label of each image that has one.
    pub labels: Mutex<BTreeMap<String, String>>,
    /// Tags whose removal the daemon refuses.
    pub refused: Mutex<BTreeSet<String>>,
    /// The clock containers are created on (else at the epoch).
    pub clock: Mutex<Option<Arc<ManualClock>>>,
}

impl FakeDocker {
    fn now(&self) -> Duration {
        let clock = self.clock.lock().unwrap();
        clock.as_ref().map_or(Duration::ZERO, |c| c.now())
    }

    /// A new container id.
    fn new_id(&self) -> String {
        let mut created = self.created.lock().unwrap();
        *created += 1;
        let id = format!("{:016x}", 0x5ca1_ab1e_0000_0000 + *created).repeat(4);
        drop(created);
        id
    }

    /// Loads an image under its ID.
    pub fn load(&self, id: &str, greeting: &str) {
        let mut images = self.images.lock().unwrap();
        images.insert(id.into(), greeting.into());
    }

    /// Loads a build's image labelled with `instance` and tags it `tag`
    /// (an image of that ID already there gains the tag).
    pub fn build(&self, id: &str, greeting: &str, tag: &str, instance: &str) {
        self.load(id, greeting);
        self.labels
            .lock()
            .unwrap()
            .insert(id.into(), instance.into());
        self.tag(id, tag);
    }

    /// `docker tag`: `tag` names the image `id` (moved from another one).
    pub fn tag(&self, id: &str, tag: &str) {
        self.tags.lock().unwrap().insert(tag.into(), id.into());
    }

    /// The tags of the image `id`.
    pub fn tags_of(&self, id: &str) -> Vec<String> {
        let tags = self.tags.lock().unwrap();
        tags.iter()
            .filter(|(_, i)| *i == id)
            .map(|(t, _)| t.clone())
            .collect()
    }

    /// `docker image ls --filter label=sandcastle-instance=<instance>`.
    pub fn image_ls(&self, instance: &str) -> Vec<Image> {
        let labels = self.labels.lock().unwrap().clone();
        let images = self.images.lock().unwrap().clone();
        images
            .into_keys()
            .filter(|id| labels.get(id).map(String::as_str) == Some(instance))
            .map(|id| Image {
                tags: self.tags_of(&id),
                id,
            })
            .collect()
    }

    /// `docker image rm <tag>`: the tag goes, and the image with its last
    /// tag, unless a container uses it (Docker refuses then, as for a tag in
    /// `refused`). `false` for a tag no image carries ("No such image").
    pub fn image_rm(&self, tag: &str) -> anyhow::Result<bool> {
        let Some(id) = self.tags.lock().unwrap().get(tag).cloned() else {
            return Ok(false);
        };
        let used = self.all().iter().any(|c| c.image == id);
        let last = self.tags_of(&id).len() == 1;
        if self.refused.lock().unwrap().contains(tag) || (last && used) {
            anyhow::bail!(
                "Error response from daemon: conflict: unable to remove repository reference \"{tag}\" (must force)"
            );
        }
        self.tags.lock().unwrap().remove(tag);
        if last {
            self.images.lock().unwrap().remove(&id);
            self.labels.lock().unwrap().remove(&id);
        }
        Ok(true)
    }

    /// Runs a container of the image `image` (replacing one of the same
    /// name); returns its URL. Only an image the daemon holds runs.
    pub fn run(
        &self,
        name: &str,
        staging: &str,
        instance: &str,
        service: &str,
        sha: &str,
        image: &str,
    ) -> Option<String> {
        self.images.lock().unwrap().get(image)?;
        let mut ports = self.ports.lock().unwrap();
        let port = 49153 + *ports;
        *ports += 1;
        drop(ports);
        let id = self.new_id();
        let mut containers = self.containers.lock().unwrap();
        containers.retain(|c| c.name != name);
        containers.push(Container {
            name: name.into(),
            id,
            staging: staging.into(),
            instance: instance.into(),
            service: service.into(),
            sha: sha.into(),
            image: image.into(),
            port,
            created: self.now(),
        });
        drop(containers);
        Some(format!("http://localhost:{port}"))
    }

    /// Creates a container stopped, labelled for a staging and an instance.
    pub fn create(&self, name: &str, staging: &str, instance: &str) {
        let (id, created) = (self.new_id(), self.now());
        let mut containers = self.containers.lock().unwrap();
        containers.retain(|c| c.name != name);
        containers.push(Container {
            name: name.into(),
            id,
            staging: staging.into(),
            instance: instance.into(),
            service: "job".into(),
            sha: String::new(),
            image: String::new(),
            port: 0,
            created,
        });
    }

    pub fn has(&self, name: &str, staging: &str, instance: &str) -> bool {
        self.labelled(staging, instance).iter().any(|c| c == name)
    }

    /// `docker rm -f <id>`: whether there was such a container.
    pub fn remove_id(&self, id: &str) -> bool {
        let mut containers = self.containers.lock().unwrap();
        let before = containers.len();
        containers.retain(|c| c.id != id);
        containers.len() < before
    }

    /// The id of the container `name`.
    pub fn id_of(&self, name: &str) -> String {
        let containers = self.containers.lock().unwrap();
        containers
            .iter()
            .find(|c| c.name == name)
            .unwrap()
            .id
            .clone()
    }

    /// `docker ps -a --no-trunc` filtered on both labels: each container's
    /// full id and name.
    pub fn listed(&self, staging: &str, instance: &str) -> Vec<Labelled> {
        let containers = self.containers.lock().unwrap();
        containers
            .iter()
            .filter(|c| c.staging == staging && c.instance == instance)
            .map(|c| Labelled {
                name: c.name.clone(),
                id: c.id.clone(),
                created: Some(c.created),
                by_instance: true,
            })
            .collect()
    }

    /// `docker ps -a` filtered on both labels: the containers' names.
    pub fn labelled(&self, staging: &str, instance: &str) -> Vec<String> {
        let containers = self.containers.lock().unwrap();
        containers
            .iter()
            .filter(|c| c.staging == staging && c.instance == instance)
            .map(|c| c.name.clone())
            .collect()
    }

    pub fn all(&self) -> Vec<Container> {
        self.containers.lock().unwrap().clone()
    }

    /// The page a published port answers, as the demo services write it:
    /// the greeting of the container's image and its SHA.
    pub(super) fn page(&self, url: &str) -> Option<String> {
        let port: u16 = url
            .strip_prefix("http://localhost:")?
            .trim_end_matches('/')
            .parse()
            .ok()?;
        let c = self
            .containers
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.port == port)?
            .clone();
        let shown = self.shows.lock().unwrap().get(&c.service).cloned();
        let sha = shown.unwrap_or(c.sha);
        let greeting = self.images.lock().unwrap()[&c.image].clone();
        Some(format!("{greeting}sha: {sha}\n"))
    }
}
