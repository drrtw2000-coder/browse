//! Snapshot diff rendering: entry diffing and changed-line formatting with table headers. Split out of
//! `snapshot.rs`, which sits at its file-size ceiling.

use super::{RenderedEntry, format_line};

pub(super) fn format_diff_line(marker: char, entry: &RenderedEntry, id: Option<&str>) -> String {
    let line = format_line(entry, id);
    let indent_len = line.len() - line.trim_start().len();
    let (indent, rest) = line.split_at(indent_len);
    match rest.strip_prefix("- ") {
        Some(body) => format!("{marker} {indent}{body}"),
        None => format!("{marker} {line}"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum DiffOp {
    Unchanged(RenderedEntry),
    Removed(RenderedEntry),
    Added(RenderedEntry),
}

pub(super) fn diff_entries(previous: &[RenderedEntry], current: &[RenderedEntry]) -> Vec<DiffOp> {
    let prev: Vec<String> = previous.iter().map(|e| format_line(e, None)).collect();
    let curr: Vec<String> = current.iter().map(|e| format_line(e, None)).collect();
    let (n, m) = (prev.len(), curr.len());
    let mut lengths = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lengths[i][j] = if prev[i] == curr[j] { lengths[i + 1][j + 1] + 1 } else { lengths[i + 1][j].max(lengths[i][j + 1]) };
        }
    }
    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && prev[i] == curr[j] {
            ops.push(DiffOp::Unchanged(current[j].clone()));
            i += 1;
            j += 1;
        } else if i < n && (j >= m || lengths[i + 1][j] >= lengths[i][j + 1]) {
            ops.push(DiffOp::Removed(previous[i].clone()));
            i += 1;
        } else {
            ops.push(DiffOp::Added(current[j].clone()));
            j += 1;
        }
    }
    ops
}

/// The changed lines of a diff, and how many entries were added, removed and unchanged. A changed table row is
/// preceded by its table's header row, unmarked, when the header itself didn't change, so its values keep their
/// column names.
pub(crate) fn diff_lines(previous: &[RenderedEntry], current: &[RenderedEntry]) -> (Vec<String>, usize, usize, usize) {
    let ops = diff_entries(previous, current);
    let prefixes = |entries: &[RenderedEntry]| entries.iter().map(|e| e.prefix.clone()).collect::<Vec<_>>();
    let (prev, curr) = (prefixes(previous), prefixes(current));
    let (mut changed_prev, mut changed_curr) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    let (mut i, mut j) = (0, 0);
    for op in &ops {
        match op {
            DiffOp::Unchanged(_) => (i, j) = (i + 1, j + 1),
            DiffOp::Removed(_) => {
                changed_prev.insert(i);
                i += 1;
            }
            DiffOp::Added(_) => {
                changed_curr.insert(j);
                j += 1;
            }
        }
    }
    let mut lines = Vec::new();
    let mut headers = std::collections::HashSet::new();
    let (mut added, mut removed, mut unchanged) = (0, 0, 0);
    let (mut i, mut j) = (0, 0);
    for op in ops {
        let header = match &op {
            DiffOp::Removed(_) => table_header(&prev, i).filter(|h| !changed_prev.contains(h)).map(|h| &previous[h]),
            DiffOp::Added(_) => table_header(&curr, j).filter(|h| !changed_curr.contains(h)).map(|h| &current[h]),
            DiffOp::Unchanged(_) => None,
        };
        if let Some(header) = header
            && headers.insert(header.prefix.clone())
        {
            lines.push(format_diff_line(' ', header, None));
        }
        match op {
            DiffOp::Unchanged(_) => {
                unchanged += 1;
                (i, j) = (i + 1, j + 1);
            }
            DiffOp::Removed(entry) => {
                removed += 1;
                i += 1;
                lines.push(format_diff_line('-', &entry, None));
            }
            DiffOp::Added(entry) => {
                added += 1;
                j += 1;
                lines.push(format_diff_line('+', &entry, entry.ref_id.as_deref()));
            }
        }
    }
    (lines, added, removed, unchanged)
}

/// For a table row line, the line of its table's first row: the header row, whose cells name the row's values.
pub(super) fn table_header(lines: &[String], index: usize) -> Option<usize> {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let line = &lines[index];
    if !line.trim_start().starts_with("- row \"") {
        return None;
    }
    let depth = indent(line);
    let table = (0..index).rev().find(|&i| indent(&lines[i]) < depth)?;
    let table_line = lines[table].trim_start();
    if table_line != "- table" && !table_line.starts_with("- table ") {
        return None;
    }
    let first = table + 1;
    (first < index && indent(&lines[first]) == depth && lines[first].trim_start().starts_with("- row \"")).then_some(first)
}
