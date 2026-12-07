//! Links to full output are recorded as paths (`/logs/<name>/<seq>/<id>`);
//! every surface (MCP, REST) answers them absolute under the config's
//! `public_url` through these two functions.

use sandcastle_core::{
    events::{StagingLogs, What},
    logs,
    staging::ResultBlock,
};

fn prefix(base: &str, links: &mut [String]) {
    for link in links {
        logs::under(base, link);
    }
}

/// The result block with its error's and its builds' links under `base`.
pub fn result(base: &str, result: ResultBlock) -> ResultBlock {
    result.under(base)
}

/// The events log with every event's links under `base`.
pub fn logs(base: &str, mut logs: StagingLogs) -> StagingLogs {
    for event in &mut logs.events {
        match &mut event.what {
            What::Ended { links, .. } => prefix(base, links),
            What::Failed(error) => prefix(base, &mut error.links),
            What::Image { image, .. } | What::Asset { image, .. } => {
                logs::under(base, &mut image.link);
            }
            _ => {}
        }
    }
    logs
}
