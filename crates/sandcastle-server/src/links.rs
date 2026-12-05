//! Links to full output are recorded as paths (`/logs/<name>/<seq>/<id>`);
//! every surface (MCP, REST) answers them absolute under the config's
//! `public_url` through these two functions.

use sandcastle_core::{
    events::{StagingLogs, What},
    staging::ResultBlock,
};

fn prefix(base: &str, links: &mut [String]) {
    for link in links {
        link.insert_str(0, base);
    }
}

/// The result block with its error's and its builds' links under `base`.
pub(crate) fn result(base: &str, mut result: ResultBlock) -> ResultBlock {
    if let Some(error) = &mut result.error {
        prefix(base, &mut error.links);
    }
    for image in result.builds.values_mut() {
        image.link.insert_str(0, base);
    }
    result
}

/// The events log with every event's links under `base`.
pub(crate) fn logs(base: &str, mut logs: StagingLogs) -> StagingLogs {
    for event in &mut logs.events {
        match &mut event.what {
            What::Ended { links, .. } => prefix(base, links),
            What::Failed(error) => prefix(base, &mut error.links),
            What::Image { image, .. } | What::Asset { image, .. } => image.link.insert_str(0, base),
            _ => {}
        }
    }
    logs
}
