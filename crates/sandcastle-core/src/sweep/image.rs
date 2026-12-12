//! The removal of an unreferenced image: its tags untagged, the image
//! deleted once no tag is left on it, its build entries and its sweep
//! record removed.

use std::collections::{BTreeMap, BTreeSet};

use crate::{faults::fault, providers::Images, store::Store};

use super::{
    Entries, Sweeper, entries_of,
    holds::{Of, finish, judge, mark, remove_keys},
    read,
};

/// The image part of a sweep, with what it reads at most once a pass.
pub(super) struct ImageSweep<'a> {
    pub(super) store: &'a dyn Store,
    pub(super) repository: String,
    /// This instance's images: ID → tags, listed again after an untag.
    pub(super) listed: Option<BTreeMap<String, Vec<String>>>,
}

impl ImageSweep<'_> {
    async fn listed(
        &mut self,
        images: &dyn Images,
        id: &str,
    ) -> anyhow::Result<Option<&Vec<String>>> {
        if self.listed.is_none() {
            let listed = images.list().await?;
            self.listed = Some(listed.into_iter().map(|i| (i.id, i.tags)).collect());
        }
        Ok(self.listed.as_ref().expect("listed").get(id))
    }

    pub(super) async fn image(
        &mut self,
        key: &str,
        of: &Of<'_>,
        entries: &mut Option<Entries>,
        s: &Sweeper<'_>,
        done: &mut Vec<String>,
    ) -> anyhow::Result<()> {
        let store = self.store;
        let refs = of.refs(|l| &l.images);
        let Some((generation, mut record)) = judge(store, key, refs, s.now, s.grace)? else {
            return Ok(());
        };
        let id = record.artifact.clone();
        let images = s.builder.image_store(&id)?.unwrap_or(s.images);
        let repository = id.split_once('@').map_or("", |(repo, _)| repo);
        if self.repository != repository {
            self.listed = None;
            repository.clone_into(&mut self.repository);
        }
        // Only an image of this instance that carries tags Sandcastle
        // issued for it, and only those tags; of a destroyed incarnation,
        // the record and its entries go also with no such tag left.
        let on = self.listed(images, &id).await?.cloned().unwrap_or_default();
        let issued: BTreeSet<_> = on.into_iter().filter(|t| record.tags.contains(t)).collect();
        if record.removing.is_none() && issued.is_empty() && of.live.is_some() {
            return Ok(());
        }
        let found = entries_of(store, entries, of.inc, &id)?;
        if !mark(store, key, generation, &mut record, issued, || Ok(found))? {
            return Ok(());
        }
        let at = record.removing.as_ref().expect("marked").at;
        let tags = self.listed(images, &id).await?.cloned().unwrap_or_default();
        for tag in tags {
            // Only a tag this image carries when listed (also on a retry),
            // and only while this removal lists it: one a build issued again
            // since stays, and so does one of a later removal.
            // shortcut: docker removes a tag by name, not on a condition; a
            // tag moved to another image between the listing and its removal
            // goes with it.
            let still = read(store, key)?.and_then(|(_, r)| r.removing);
            if !still.is_some_and(|r| r.at == at && r.tags.contains(&tag)) {
                continue;
            }
            self.listed = None;
            if let Err(e) = images.untag_from(&tag, &id).await {
                anyhow::bail!("image {id}: untagging {tag}: {e:#}; a later pass tries again");
            }
        }
        // Still marked: a crash from here leaves the delete to a later pass.
        fault!(s.faults, "after-untag");
        if let Err(e) = images.delete(&id).await {
            anyhow::bail!("image {id}: deleting it: {e:#}; a later pass tries again");
        }
        let removal = record.removing.as_ref().expect("marked");
        let line = |entry: &str| format!("{} {entry} (image {id})", of.verb());
        remove_keys(store, removal, line, |l| of.whose(l), done)?;
        let Some(removal) = finish(store, key, at)? else {
            return Ok(());
        };
        if removal.tags.is_empty() {
            return Ok(());
        }
        let id = id.rsplit('@').next().unwrap_or(&id);
        let untagged: Vec<_> = removal.tags.iter().map(String::as_str).collect();
        let (verb, whose) = (of.verb(), of.whose(removal.last.as_ref()));
        let kept: Vec<_> = (self
            .listed(images, &record.artifact)
            .await?
            .into_iter()
            .flatten())
        .filter(|t| !removal.tags.contains(*t))
        .map(String::as_str)
        .collect();
        done.push(if kept.is_empty() {
            format!(
                "{verb} image {id} (untagged {}); {whose}",
                untagged.join(", ")
            )
        } else {
            format!(
                "untagged image {id} ({}); it stays, still tagged {}; {whose}",
                untagged.join(", "),
                kept.join(", ")
            )
        });
        Ok(())
    }
}
