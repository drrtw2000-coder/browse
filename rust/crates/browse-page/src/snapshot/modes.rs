//! Phase 4 snapshot modes: the mode enum, result metadata, and the outline/region/text views over the
//! compact capture. Split out of `snapshot.rs`, which sits at its file-size ceiling.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use serde_json::{Value, json};

use super::{Options, RenderedEntry, format_line};
use crate::page::TabPage;

/// Snapshot modes (Phase 4, additive): `compact` is the existing default; `outline`, `region` and `full`
/// are views over the compact capture, `aria` and `text` have their own reads. The default does not flip
/// to `region` until Gate 4's ABBA evidence says so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Compact,
    Aria,
    Outline,
    Region,
    Full,
    Text,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Compact => "compact",
            Mode::Aria => "aria",
            Mode::Outline => "outline",
            Mode::Region => "region",
            Mode::Full => "full",
            Mode::Text => "text",
        }
    }

    pub(super) fn from_name(name: Option<&str>) -> Mode {
        match name {
            Some("aria") => Mode::Aria,
            Some("outline") => Mode::Outline,
            Some("region") => Mode::Region,
            Some("full") => Mode::Full,
            Some("text") => Mode::Text,
            _ => Mode::Compact,
        }
    }
}

/// A snapshot's text plus its additive result metadata (Phase 4) for the tool layer. Internal page reads
/// use `snapshot`, which drops the metadata.
pub struct Outcome {
    pub text: String,
    pub meta: Option<Value>,
}

/// The Phase 4 result metadata: identity (`snapshotId`/`epoch`), size `counts`, and `truncation` (what was
/// left out and why). `epoch` is None only for text mode, which commits no refs.
pub(super) fn result_meta(epoch: Option<u64>, mode: Mode, items: usize, refs: usize, omitted_items: usize, omitted_chars: usize, reason: Option<&str>) -> Value {
    json!({
        "snapshotId": epoch.map(|epoch| format!("s{epoch}")),
        "epoch": epoch,
        "mode": mode.as_str(),
        "counts": { "items": items, "refs": refs },
        "truncation": { "omittedItems": omitted_items, "omittedChars": omitted_chars, "reason": reason },
    })
}

/// The roles an outline snapshot keeps beside headings and links: the landmarks, and the iframes they nest under.
const OUTLINE_ROLES: &[&str] = &[
    "heading", "link", "navigation", "banner", "main", "contentinfo", "complementary", "region", "search",
    "form", "dialog", "alertdialog", "iframe",
];

fn is_landmark(role: &str) -> bool {
    matches!(role, "navigation" | "banner" | "main" | "contentinfo" | "complementary" | "region" | "search" | "form" | "dialog" | "alertdialog")
}

/// Outline view (Phase 4): keep headings, links and landmarks, re-indent to the shallowest kept line, and
/// append the counts. Returns the kept entries (counts line last), the omitted line count and its characters.
pub(super) fn outline_filter(entries: Vec<RenderedEntry>) -> (Vec<RenderedEntry>, usize, usize) {
    let level = |entry: &RenderedEntry| (entry.prefix.len() - entry.prefix.trim_start().len()) / 2;
    let (mut headings, mut links, mut landmarks) = (0usize, 0usize, 0usize);
    let (mut omitted_items, mut omitted_chars) = (0usize, 0usize);
    let mut kept: Vec<RenderedEntry> = Vec::new();
    for entry in entries {
        let role = entry.role.as_deref().unwrap_or("");
        if OUTLINE_ROLES.contains(&role) {
            match role {
                "heading" => headings += 1,
                "link" => links += 1,
                _ if is_landmark(role) => landmarks += 1,
                _ => {}
            }
            kept.push(entry);
        } else {
            omitted_items += 1;
            omitted_chars += format_line(&entry, None).chars().count();
        }
    }
    let shallowest = kept.iter().map(|entry| level(entry)).min().unwrap_or(0);
    let mut out: Vec<RenderedEntry> = kept
        .into_iter()
        .map(|entry| {
            let indent = "  ".repeat(level(&entry).saturating_sub(shallowest));
            RenderedEntry { prefix: format!("{indent}{}", entry.prefix.trim_start()), ..entry }
        })
        .collect();
    let plural = |n: usize, one: &str, many: &str| if n == 1 { one.to_string() } else { many.to_string() };
    out.push(RenderedEntry {
        prefix: format!(
            "- ... outline counts: {headings} {}, {links} {}, {landmarks} {} ({} {} omitted)",
            plural(headings, "heading", "headings"),
            plural(links, "link", "links"),
            plural(landmarks, "landmark", "landmarks"),
            omitted_items,
            plural(omitted_items, "line", "lines"),
        ),
        ..Default::default()
    });
    (out, omitted_items, omitted_chars)
}

/// A region entry's priority tier: on-screen interactive first, then on-screen structural, then the rest
/// on screen, then the same three off screen. Interactive means a selector (so a ref) or a dialog role;
/// structural means headings, landmarks and containers. Entries from a capture without viewport tagging
/// are all off screen, which degrades the tiers to interactive/structural/rest.
fn region_tier(entry: &RenderedEntry) -> u8 {
    let interactive = entry.selector.is_some() || matches!(entry.role.as_deref(), Some("dialog" | "alertdialog" | "alert"));
    let structural = matches!(
        entry.role.as_deref(),
        Some("heading" | "navigation" | "main" | "banner" | "contentinfo" | "complementary" | "region" | "search" | "form" | "list" | "table" | "listbox" | "menu" | "tree" | "img")
    );
    match (entry.in_viewport, interactive, structural) {
        (true, true, _) => 0,
        (true, false, true) => 1,
        (true, false, false) => 2,
        (false, true, _) => 3,
        (false, false, true) => 4,
        (false, false, false) => 5,
    }
}

/// Region view (Phase 4): over the whole candidate pool, keep entries by viewport-then-role tier (see
/// `region_tier`, each tier in document order) up to `cap` lines. Notes stay in place and never count
/// toward the cap. Viewport flags are frame-local: a child frame's entries are tagged against that
/// frame's own viewport, so an off-screen iframe's content still reads as on screen. Returns kept
/// entries and the omitted count/chars.
pub(super) fn region_select(entries: Vec<RenderedEntry>, cap: i64) -> (Vec<RenderedEntry>, usize, usize) {
    let cap = cap.max(0) as usize;
    let real: Vec<usize> = entries.iter().enumerate().filter(|(_, entry)| entry.role.is_some()).map(|(index, _)| index).collect();
    if real.len() <= cap {
        return (entries, 0, 0);
    }
    let mut order = real.clone();
    order.sort_by_key(|&index| (region_tier(&entries[index]), index));
    let mut keep = vec![false; entries.len()];
    for &index in order.iter().take(cap) {
        keep[index] = true;
    }
    let (mut omitted_items, mut omitted_chars) = (0usize, 0usize);
    let mut out = Vec::with_capacity(entries.len());
    for (index, entry) in entries.into_iter().enumerate() {
        if entry.role.is_none() || keep[index] {
            out.push(entry);
        } else {
            omitted_items += 1;
            omitted_chars += format_line(&entry, None).chars().count();
        }
    }
    (out, omitted_items, omitted_chars)
}

/// Text mode (Phase 4): the main document's main-content plain text from the helpers world's `captureText`
/// — the text compact snapshots discard with a note. No refs are registered and no baseline moves: a read.
pub(super) async fn text_snapshot(page: &Arc<TabPage>, options: &Options) -> Result<Outcome> {
    if options.diff || options.delta {
        bail!("diff and delta work with the compact snapshot only; leave mode unset");
    }
    page.ensure_no_dialog().await?;
    let frame = page.main_frame();
    let value = tokio::time::timeout(Duration::from_millis(options.timeout_ms), page.call_value(&frame, "captureText", vec![], false))
        .await
        .map_err(|_| anyhow!("Text snapshot timed out after {} ms: the page did not answer in time", options.timeout_ms))??;
    let text = value["text"].as_str().unwrap_or_default().to_string();
    let blocks = value["blocks"].as_u64().unwrap_or(0) as usize;
    let chars = value["chars"].as_u64().unwrap_or(0) as usize;
    let iframes = value["iframes"].as_u64().unwrap_or(0);
    let truncated = value["truncated"].as_bool().unwrap_or(false);
    let shown_chars = text.chars().count();
    let mut notes: Vec<String> = Vec::new();
    if options.within.is_some() {
        notes.push("- ... text mode reads the main document; the within scope was ignored".into());
    }
    if let Some(query) = &options.find {
        notes.push(format!("- ... text mode ignores find ({query:?}); take a compact snapshot to search the page"));
    }
    if iframes > 0 {
        notes.push(format!("- ... {iframes} iframe(s) are not included in text mode; use mode compact or aria for frame content"));
    }
    if truncated {
        notes.push(format!("- ... text truncated at {shown_chars} characters"));
    }
    let composed = if text.is_empty() {
        notes.join("\n")
    } else if notes.is_empty() {
        text
    } else {
        format!("{}\n\n{}", notes.join("\n"), text)
    };
    let reason = truncated.then_some("textCap");
    Ok(Outcome {
        text: composed,
        meta: Some(result_meta(None, Mode::Text, blocks, 0, 0, chars.saturating_sub(shown_chars), reason)),
    })
}

