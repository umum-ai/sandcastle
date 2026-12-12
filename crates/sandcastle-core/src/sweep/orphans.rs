//! Orphan image tags: an image the local builder's `docker load` landed
//! after the claim of its attempt went (its execution dead, its staging
//! destroyed), which no `builds/` entry and no image record names.

use std::collections::BTreeSet;

use crate::builds::{self, Entry};

use super::{SWEEP, Sweeper, read};

/// Removes every tag of the builder ([`crate::providers::Builder::tag`]) on
/// the instance's images that no `builds/` entry's attempt and no image
/// record names, one line each. The images are listed first, then the
/// entries, then the records: a build claims its key before it loads its
/// image, and its image record names the tag before `Built` replaces the
/// claim, so a tag of a build that runs or ended is always found named.
///
/// # Errors
///
/// When a listing or a read fails: nothing is removed then.
pub(super) async fn orphans(s: &Sweeper<'_>, done: &mut Vec<String>) -> anyhow::Result<()> {
    let prefix = s.builder.tag("");
    let listed = s.images.list().await?;
    let mut named = BTreeSet::new();
    for key in s.store.list(builds::BUILDS)? {
        match builds::read(s.store, &key)? {
            Some((
                _,
                Entry::Claimed { attempt, .. }
                | Entry::Failed { attempt, .. }
                | Entry::Removing { attempt, .. },
            )) => {
                named.insert(s.builder.tag(&attempt));
            }
            Some((_, Entry::Built { .. })) | None => {}
        }
    }
    for key in s.store.list(SWEEP)? {
        if key.contains("/images/")
            && let Some((_, record)) = read(s.store, &key)?
        {
            named.extend(record.tags);
        }
    }
    for image in listed {
        for tag in image.tags {
            if tag
                .strip_prefix(&prefix)
                .is_some_and(|t| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()))
                && !named.contains(&tag)
                && s.images.untag(&tag).await?
            {
                s.images.delete(&image.id).await?;
                done.push(format!("removed the image tag {tag}, which no build names"));
            }
        }
    }
    Ok(())
}
