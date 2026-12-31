use crate::js;

use super::line_diff::{Edit, EditKind};

/// Unchanged lines printed on each side of a change.
const CONTEXT: usize = 3;

/// `hunks`: the changes in hunks, each one `@@` line naming the block it is in, then its lines with
/// `+`, `-` or a space glued in front, [`CONTEXT`] unchanged lines on each side. Changes whose
/// context would touch or overlap, six unchanged lines apart or closer, share one hunk.
pub(super) fn hunks(edits: &[Edit], before: &[&str], after: &[&str]) -> Vec<String> {
    let before_indents = Indents::of(before);
    let after_indents = Indents::of(after);
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    while let Some(edit) = edits.get(index) {
        if edit.kind == EditKind::Same {
            index += 1;
            continue;
        }
        let start = index.saturating_sub(CONTEXT);
        // Extend over changes until a run of more than twice the context separates the next one.
        let mut end = index;
        let mut quiet = 0;
        for (next, edit) in edits.iter().enumerate().skip(index) {
            if edit.kind == EditKind::Same {
                quiet += 1;
                if quiet > 2 * CONTEXT {
                    break;
                }
            } else {
                quiet = 0;
                end = next;
            }
        }
        let stop = edits.len().min(end + 1 + CONTEXT);
        let lines = edits.get(start..stop).unwrap_or_default();
        out.push(block_line(
            lines,
            before,
            after,
            &before_indents,
            &after_indents,
        ));
        for edit in lines {
            let mark = match edit.kind {
                EditKind::Same => ' ',
                EditKind::Removed => '-',
                EditKind::Added => '+',
            };
            out.push(format!("{mark}{}", edit_text(edit, before, after)));
        }
        index = stop;
    }
    out
}

/// `blockLine`: `@@` and the block the hunk's first change is in, the nearest line above that
/// change with less indentation, without its indentation, its list dash and its trailing colon
/// (`@@ main [ref=e293]`), so the agent can snapshot that block by its ref. Looked up in the
/// current text, or in the earlier one for a hunk that only removes lines; `@@` alone at the top
/// level.
fn block_line(
    lines: &[Edit],
    before: &[&str],
    after: &[&str],
    before_indents: &Indents,
    after_indents: &Indents,
) -> String {
    // Kept as the TypeScript has it, though no input reaches it: a hunk starts at a change.
    let Some(first) = lines.iter().find(|edit| edit.kind != EditKind::Same) else {
        return "@@".to_owned();
    };
    let removes_only = lines.iter().all(|edit| edit.kind != EditKind::Added);
    let (text, position, indents) = if removes_only {
        (before, first.before, before_indents)
    } else {
        (after, first.after, after_indents)
    };
    let depth = indent_of(edit_text(first, before, after));
    // The nearest line above with less indentation: precomputed in one pass over each text,
    // since every hunk of a big changed region asks the same question. When the line's own
    // indentation is what the lookup is for (always but a mixed hunk whose first removed line
    // sat at a different depth), the answer is the previous-smaller chain's last step.
    let found = if indents.values.get(position).copied() == Some(depth) {
        indents.previous_smaller.get(position).copied().flatten()
    } else {
        let mut found = None;
        for index in (0..position).rev() {
            if indents.values.get(index).copied().unwrap_or_default() < depth {
                found = Some(index);
                break;
            }
        }
        found
    };
    if let Some(index) = found
        && let Some(line) = text.get(index)
    {
        // `.trimStart().replace(/^- /, '').replace(/:$/, '')`: `$` without the `m` flag is the
        // end of the line only.
        let name = js::trim_start(line);
        let name = name.strip_prefix("- ").unwrap_or(name);
        let name = name.strip_suffix(':').unwrap_or(name);
        return format!("@@ {name}");
    }
    "@@".to_owned()
}

/// Each line's leading whitespace in UTF-16 units, and the nearest line above it with less
/// indentation.
struct Indents {
    values: Vec<usize>,
    previous_smaller: Vec<Option<usize>>,
}

impl Indents {
    fn of(lines: &[&str]) -> Self {
        let values: Vec<usize> = lines.iter().map(|line| indent_of(line)).collect();
        let mut previous_smaller = vec![None; values.len()];
        let mut open: Vec<usize> = Vec::new();
        for (index, &value) in values.iter().enumerate() {
            while let Some(&top) = open.last() {
                if values.get(top).copied().unwrap_or_default() < value {
                    break;
                }
                open.pop();
            }
            if let Some(slot) = previous_smaller.get_mut(index) {
                *slot = open.last().copied();
            }
            open.push(index);
        }
        Self {
            values,
            previous_smaller,
        }
    }
}

/// The line an edit prints: the current text's for an added line, the earlier text's otherwise.
fn edit_text<'a>(edit: &Edit, before: &[&'a str], after: &[&'a str]) -> &'a str {
    let line = match edit.kind {
        EditKind::Added => after.get(edit.after),
        EditKind::Same | EditKind::Removed => before.get(edit.before),
    };
    line.copied().unwrap_or_default()
}

/// `indentOf`, `line.length - line.trimStart().length`: the JavaScript whitespace a line starts
/// with, in UTF-16 units. Counted from the start alone, the same number without measuring the
/// whole line: a hunk in a long section looks back over every line above it for its block.
fn indent_of(line: &str) -> usize {
    line.chars()
        .take_while(|character| js::is_space(*character))
        .map(char::len_utf16)
        .sum()
}
