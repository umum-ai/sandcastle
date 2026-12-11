//! The full output of a tool run, kept in the Store under
//! `logs/<name>/<seq>/<id>` (PRD §7.2), and the excerpt a failure shows of it
//! (PRD §6.6).

use std::{
    future::ready,
    ops::ControlFlow::{Break, Continue},
};

use crate::{
    again::stored_on,
    store::{Store, StoreError},
};

/// The most of an output kept whole; past it, its first and last half.
pub const OUTPUT_LIMIT: usize = 16 << 20;
/// An excerpt holds at most this many lines and bytes.
pub const EXCERPT_LINES: usize = 40;
pub const EXCERPT_BYTES: usize = 4096;

pub const LOGS: &str = "logs/";

/// How the name of a roots' run begins in place of a staging's, in a link
/// and to [`keep`]: no staging's name holds a `.`.
pub const ROOTS: &str = "roots.";

/// The record's key: a roots' output is among its run's records
/// ([`crate::roots::keys`]), never among a staging's.
fn key(name: &str, seq: u64, id: &str) -> String {
    name.strip_prefix(ROOTS).map_or_else(
        || format!("{LOGS}{name}/{seq}/{id}"),
        |run| format!("{}{run}/{seq}/{id}", crate::roots::keys::OUTPUTS),
    )
}

/// The link `serve` answers for a record, before its base URL; the path
/// mirrors a staging's Store key.
#[must_use]
pub fn link(name: &str, seq: u64, id: &str) -> String {
    format!("/{LOGS}{name}/{seq}/{id}")
}

/// Puts a recorded link under `base` (the instance's `public_url`): a path
/// `link` gives; a builder's own absolute link stays as it is.
pub fn under(base: &str, link: &mut String) {
    if link.starts_with('/') {
        link.insert_str(0, base);
    }
}

/// The Store key of a link's path, when the path is one `link` gives: a
/// valid name (a staging's, or a roots' run's), a seq and an id of 32 lowercase hex digits.
#[must_use]
pub fn key_of(name: &str, seq: &str, id: &str) -> Option<String> {
    let id_ok = id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
    let seq: u64 = seq.parse().ok()?;
    let valid = crate::staging::valid_name(name.strip_prefix(ROOTS).unwrap_or(name));
    (valid && id_ok).then(|| key(name, seq, id))
}

/// Keeps `output` (bounded) under a new unguessable id; returns its link.
///
/// # Errors
///
/// When no random id can be made or the Store fails.
pub fn keep(store: &dyn Store, name: &str, seq: u64, output: &str) -> Result<String, StoreError> {
    let id = random_id()?;
    put(store, name, seq, &id, output)
}

/// [`keep`] in a run that asks again ([`stored_on`]): a repeat finds what it
/// wrote under the same id, and none is made once the run no longer `leads`,
/// asked before each: `None` then.
///
/// # Errors
///
/// As [`keep`].
pub(crate) async fn keep_again<F: Future<Output = Result<bool, StoreError>> + Send>(
    store: &dyn Store,
    name: &str,
    seq: u64,
    output: &str,
    leads: impl Fn() -> F + Send + Sync,
) -> Result<Option<String>, StoreError> {
    let id = random_id()?;
    let before = || async {
        let leads = leads().await?;
        Ok(if leads { Continue(()) } else { Break(None) })
    };
    let attempt = || match put(store, name, seq, &id, output) {
        // an id no other output has
        Err(StoreError::Conflict(_)) => Ok(Some(Some(link(name, seq, &id)))),
        kept => kept.map(|link| Some(Some(link))),
    };
    stored_on("keeping an output", before, |()| ready(attempt())).await
}

fn random_id() -> Result<String, StoreError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| StoreError::Io(format!("random id: {e}")))?;
    Ok(crate::bundles::hex::encode(&bytes))
}

fn put(
    store: &dyn Store,
    name: &str,
    seq: u64,
    id: &str,
    output: &str,
) -> Result<String, StoreError> {
    let text = bound(output, OUTPUT_LIMIT);
    store.put(&key(name, seq, id), text.as_bytes(), 0)?;
    Ok(link(name, seq, id))
}

/// `text` whole up to `limit` bytes; past it, its first and last `limit / 2`
/// bytes with a mark where the middle was cut.
#[must_use]
pub fn bound(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let head = text.floor_char_boundary(limit / 2);
    let tail = text.ceil_char_boundary(text.len() - limit / 2);
    format!(
        "{}\n[… {} bytes cut here …]\n{}",
        &text[..head],
        tail - head,
        &text[tail..]
    )
}

/// The end of a tool's output: its last 40 lines, at most their last 4 KiB,
/// without leading blank lines.
#[must_use]
pub fn excerpt(output: &str) -> String {
    let output = output.trim_end();
    let start = output
        .rmatch_indices('\n')
        .nth(EXCERPT_LINES - 1)
        .map_or(0, |(i, _)| i + 1);
    let start = start.max(output.ceil_char_boundary(output.len().saturating_sub(EXCERPT_BYTES)));
    output[start..].trim_start_matches('\n').to_owned()
}

/// A probe's excerpt: `head` (the URL and what the attempt got) whole, then
/// as much of the body's start as the bounds leave, marked when shortened.
#[must_use]
pub fn probe_excerpt(head: &str, body: &str) -> String {
    let whole = format!("{head}\n{body}");
    let whole = whole.trim_end();
    if whole.lines().count() <= EXCERPT_LINES && whole.len() <= EXCERPT_BYTES {
        return whole.to_owned();
    }
    let mark = "\n[… body shortened]";
    // shortcut: a head too long for a body and its mark is cut alone; only a
    // URL of near 4 KiB gets here.
    if head.len() + 1 + mark.len() > EXCERPT_BYTES {
        return head[..head.floor_char_boundary(EXCERPT_BYTES)].to_owned();
    }
    let lines = EXCERPT_LINES.saturating_sub(head.lines().count() + 1);
    let bytes = EXCERPT_BYTES.saturating_sub(head.len() + 1 + mark.len());
    let end = body
        .match_indices('\n')
        .nth(lines.saturating_sub(1))
        .map_or(body.len(), |(i, _)| i);
    let end = body.floor_char_boundary(end.min(bytes));
    format!("{head}\n{}{mark}", &body[..end])
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    #[test]
    fn an_output_past_the_limit_keeps_its_head_and_tail() {
        assert_eq!(bound("short", 8), "short");
        let cut = bound("aaaa-middle-zzzz", 8);
        assert_eq!(cut, "aaaa\n[… 8 bytes cut here …]\nzzzz");
        // never inside a character
        let cut = bound("ééééé", 4);
        assert_eq!(cut, "é\n[… 6 bytes cut here …]\né");
    }

    #[test]
    fn an_excerpt_is_the_last_40_lines_and_4_kib() {
        let lines = (1..=100).fold(String::new(), |mut lines, n| {
            let _ = writeln!(lines, "line {n}");
            lines
        });
        let e = excerpt(&lines);
        assert!(e.starts_with("line 61\n") && e.ends_with("line 100"), "{e}");
        assert_eq!(e.lines().count(), 40);
        let long = format!("start\n{}\nend", "x".repeat(10_000));
        let e = excerpt(&long);
        assert_eq!(e.len(), EXCERPT_BYTES);
        assert!(e.ends_with("x\nend"));
        // no blank line leads it
        let e = excerpt(&format!("a\n{}\n\nlast", "b\n".repeat(38)));
        assert!(e.starts_with("b\n"), "{e}");
    }

    #[test]
    fn a_probe_excerpt_keeps_the_url_and_status_and_shortens_the_body() {
        let head = "GET http://h/\nstatus 200, body without \"abc\"";
        assert_eq!(probe_excerpt(head, "ok"), format!("{head}\nok"));
        let e = probe_excerpt(head, &"page line\n".repeat(1000));
        assert!(
            e.starts_with(head) && e.ends_with("[… body shortened]"),
            "{e}"
        );
        assert!(e.lines().count() <= EXCERPT_LINES && e.len() <= EXCERPT_BYTES);
        let e = probe_excerpt(head, &"y".repeat(10_000));
        assert!(e.starts_with(head) && e.len() <= EXCERPT_BYTES);
        // a URL that leaves no room for the body and its mark
        for len in [4000, 4062, 4080] {
            let head = format!("GET http://h/{}\nstatus 503", "u".repeat(len));
            let e = probe_excerpt(&head, &"unavailable\n".repeat(50));
            assert!(e.len() <= EXCERPT_BYTES, "{len}: {}", e.len());
            if head.len() <= EXCERPT_BYTES {
                assert!(e.starts_with(&head), "{len}");
            }
            if len == 4000 {
                assert!(e.ends_with("\n[… body shortened]"), "{e}");
            }
        }
    }

    #[test]
    fn a_link_maps_back_to_its_key_only_when_well_formed() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(link("demo", 2, id), format!("/logs/demo/2/{id}"));
        assert_eq!(key_of("demo", "2", id), Some(format!("logs/demo/2/{id}")));
        for (name, seq, id) in [
            ("..", "2", id),
            ("demo", "x", id),
            ("demo", "2", "0123"),
            ("demo", "2", &id.to_uppercase()),
        ] {
            assert_eq!(key_of(name, seq, id), None, "{name} {seq} {id}");
        }
    }
}
