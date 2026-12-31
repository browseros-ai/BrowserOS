use std::iter;

use crate::aria_node::{AriaChild, AriaNode};
use crate::js;
use crate::neo::shown_text;
use crate::snapshot::{PartialFrame, Snapshot};

use super::node_text::{NodeAlone, node_text_in, text_line};

/// One line of Playwright's text, with the node whose key line it is. A text line, the lines
/// under a key and a comment have none.
pub(crate) struct TreeLine<'a> {
    pub(crate) text: String,
    pub(crate) node: Option<&'a AriaNode>,
}

/// What an iframe's own text is in the two formats that print Playwright's lines for every node.
#[derive(Clone, Copy, Debug)]
pub(crate) enum IframeText {
    /// Playwright's text: the fallback markup written between the iframe's tags is the node's
    /// text and prints on its line, and, as upstream prints no child of a node with text, the
    /// frame's content stitched under it does not.
    Fallback,
    /// `mode: 'full'`: Neo's rule (`shown_text`) drops that markup, which no browser shows, so the
    /// iframe opens a block of its frame's content as an iframe without fallback does.
    Dropped,
}

/// One entry of the walk's own stack: a child still to print, at its depth.
enum Step<'a> {
    Text(&'a str),
    Node(&'a AriaNode),
}

/// Playwright's own text for a snapshot, as `ariaSnapshot()` returns it with `mode: 'default'`
/// and in every mode under the conformance switch: upstream's lines for every node, an iframe's
/// fallback text kept, and each frame that could not be read as a `# partial:` comment under its
/// iframe. No head line and no cap: none of Neo's facts about the page prints in this format.
///
/// Ported from the TypeScript renderer's `renderSnapshot` (neo-playwright-js
/// `prelude/snapshot.ts`), whose output it must equal byte for byte.
pub(crate) fn tree_text(snapshot: &Snapshot) -> String {
    let lines = yaml_lines(snapshot, IframeText::Fallback);
    let length: usize = lines.iter().map(|line| line.text.len()).sum();
    let mut text = String::with_capacity(length + lines.len().saturating_sub(1));
    for (index, line) in lines.iter().enumerate() {
        if index > 0 {
            text.push('\n');
        }
        text.push_str(&line.text);
    }
    text
}

/// `yamlLines`: upstream's lines for the snapshot's tree, `iframe` saying what an iframe's text
/// is, with each frame that could not be read placed as a `# partial:` comment.
pub(crate) fn yaml_lines(snapshot: &Snapshot, iframe: IframeText) -> Vec<TreeLine<'_>> {
    with_partial_frames(tree_lines(&snapshot.tree, iframe), &snapshot.partial)
}

/// [`yaml_lines`] together with the number of lines printed for the tree's inert roots (the nodes
/// marked inert whose ancestors are not), which [`tree_text::tree_lines`]'s walk counts as it goes
/// instead of walking the tree again.
pub(crate) fn yaml_lines_with_inert(
    snapshot: &Snapshot,
    iframe: IframeText,
) -> (Vec<TreeLine<'_>>, usize) {
    let (lines, inert_lines) = tree_lines_counting_inert(&snapshot.tree, iframe);
    (with_partial_frames(lines, &snapshot.partial), inert_lines)
}

/// `treeLines`: upstream's lines for `tree`, each element's key line with its node, `iframe`
/// saying what an iframe's text is.
///
/// Upstream's renderer recurses once per level. This walk keeps its pending children on its own
/// stack, as the TypeScript does, so no tree is too deep for it. A node's own lines are
/// `node_text`'s for the node alone, split at each line break: the first is indented and gains the
/// colon that opens the node's block when its children follow, the rest are indented. That split
/// is the TypeScript's and changes bytes: where a role or a ref holds a line break, upstream's own
/// whole-tree text keeps the colon at the end of the quoted key and the key's later lines at the
/// margin, while this text puts the colon after the key's first line and indents the rest.
pub(crate) fn tree_lines<'a, Tree>(tree: Tree, iframe: IframeText) -> Vec<TreeLine<'a>>
where
    Tree: IntoIterator<Item = &'a AriaNode>,
    Tree::IntoIter: DoubleEndedIterator,
{
    tree_lines_counting_inert(tree, iframe).0
}

/// [`tree_lines`] plus the count of lines printed under the tree's inert roots.
fn tree_lines_counting_inert<'a, Tree>(tree: Tree, iframe: IframeText) -> (Vec<TreeLine<'a>>, usize)
where
    Tree: IntoIterator<Item = &'a AriaNode>,
    Tree::IntoIter: DoubleEndedIterator,
{
    let mut lines = Vec::new();
    let mut inert_lines = 0usize;
    // One node's own text and key, reused for every node.
    let mut own = String::new();
    let mut key_buf = String::new();
    let mut steps: Vec<(Step<'_>, usize, bool)> = tree
        .into_iter()
        .rev()
        .map(|node| (Step::Node(node), 0, false))
        .collect();
    while let Some((step, depth, parent_inert)) = steps.pop() {
        own.clear();
        let (node, under_inert) = match step {
            Step::Text(text) => {
                text_line(text, &mut own);
                lines.push(TreeLine {
                    text: line_headed(depth, &own, ""),
                    node: None,
                });
                if parent_inert {
                    inert_lines += 1;
                }
                continue;
            }
            // A text node prints as its text alone, and its line is no element's.
            Step::Node(node) if node.role == "text" => {
                let under_inert = parent_inert || node.inert == Some(true);
                text_line(node.text.as_deref().unwrap_or_default(), &mut own);
                lines.push(TreeLine {
                    text: line_headed(depth, &own, ""),
                    node: None,
                });
                if under_inert {
                    inert_lines += 1;
                } else {
                    scan_skipped_children(node, iframe, &mut inert_lines);
                }
                continue;
            }
            Step::Node(node) => {
                let under_inert = parent_inert || node.inert == Some(true);
                (node, under_inert)
            }
        };
        let text = match iframe {
            IframeText::Fallback => node.text.as_deref(),
            IframeText::Dropped => shown_text(node),
        };
        node_text_in(
            &NodeAlone {
                text,
                ..NodeAlone::from(node)
            },
            &mut own,
            &mut key_buf,
        );
        // Alone, a node whose children print under it has no text, url or placeholder, so
        // upstream printed it as a leaf, without the colon.
        let opens_children = text.is_none()
            && node.url.is_none()
            && node.placeholder.is_none()
            && !node.children.is_empty();
        let mut own_lines = own.split('\n');
        let key = own_lines.next().unwrap_or_default();
        let colon = if opens_children { ":" } else { "" };
        lines.push(TreeLine {
            text: line_headed(depth, key, colon),
            node: Some(node),
        });
        if under_inert {
            inert_lines += 1;
        }
        for line in own_lines {
            lines.push(TreeLine {
                text: line_headed(depth, line, ""),
                node: None,
            });
            if under_inert {
                inert_lines += 1;
            }
        }
        // Upstream prints no child of a node with a text; those children are not walked for the
        // lines, but an inert root among them still prints its own lines at the top level when
        // `mode: 'full'` counts the lines of the inert roots.
        if text.is_none() {
            steps.extend(node.children.iter().rev().map(|child| {
                let step = match child {
                    AriaChild::Text(text) => Step::Text(text),
                    AriaChild::Node(node) => Step::Node(node),
                };
                (step, depth + 1, under_inert)
            }));
        } else if !under_inert {
            scan_skipped_children(node, iframe, &mut inert_lines);
        }
    }
    (lines, inert_lines)
}

/// Counts the lines of the inert roots among a node's children, whose subtrees the line walk
/// skips because it prints no child of a node with text (or of a `text` node).
fn scan_skipped_children(node: &AriaNode, iframe: IframeText, inert_lines: &mut usize) {
    for child in &node.children {
        if let AriaChild::Node(child) = child {
            collect_inert_roots(child, &mut |root| {
                let (lines, _) = tree_lines_counting_inert(iter::once(root), iframe);
                *inert_lines += lines.len();
            });
        }
    }
}

/// Calls `found` for each node marked inert whose ancestors are not, without entering an inert
/// node, as `inertRoots` does.
fn collect_inert_roots<'a>(node: &'a AriaNode, found: &mut impl FnMut(&'a AriaNode)) {
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        if node.inert == Some(true) {
            found(node);
        } else {
            pending.extend(node.children.iter().rev().filter_map(|child| match child {
                AriaChild::Node(node) => Some(&**node),
                AriaChild::Text(_) => None,
            }));
        }
    }
}

/// One line at `depth`: two spaces per level, then `text` and `tail`, in one allocation.
fn line_headed(depth: usize, text: &str, tail: &str) -> String {
    let mut line = String::with_capacity(depth * 2 + text.len() + tail.len());
    for _ in 0..depth {
        line.push_str("  ");
    }
    line.push_str(text);
    line.push_str(tail);
    line
}

/// `yamlLines`: `lines` with each partial frame's comment two spaces under its iframe's line, and
/// the comments with no line at the end.
///
/// Every iframe's line is found before any comment goes in. The comments then go in from the
/// bottom up, after a stable sort by that line, so two for one iframe each go directly under it
/// and end reversed. The unplaced ones are put in front of each other, reversed too. Both
/// reversals are bytes of the TypeScript's text.
fn with_partial_frames<'a>(
    mut lines: Vec<TreeLine<'a>>,
    partial: &[PartialFrame],
) -> Vec<TreeLine<'a>> {
    let mut placed: Vec<(Option<usize>, &PartialFrame)> = partial
        .iter()
        .map(|frame| (iframe_line(&lines, &frame.r#ref), frame))
        .collect();
    // `placed.sort((a, b) => b.line - a.line)`, with `None` for the TypeScript's -1: last.
    placed.sort_by(|(above, _), (below, _)| below.cmp(above));
    let mut unplaced = Vec::new();
    for (line, frame) in placed {
        let comment = format!("# partial: {} not read ({})", frame.frame, frame.reason);
        let Some(index) = line else {
            unplaced.insert(
                0,
                TreeLine {
                    text: comment,
                    node: None,
                },
            );
            continue;
        };
        let indent = lines
            .get(index)
            .map_or("", |iframe| leading_space(&iframe.text))
            .to_owned();
        lines.insert(
            index + 1,
            TreeLine {
                text: format!("{indent}  {comment}"),
                node: None,
            },
        );
    }
    lines.extend(unplaced);
    lines
}

/// `iframeLine`: the line of the node whose ref is `iframe_ref`; else the first element line
/// (`/^\s*- /`) whose text holds `[ref=<iframe_ref>]`, which page text can also hold.
fn iframe_line(lines: &[TreeLine<'_>], iframe_ref: &str) -> Option<usize> {
    lines
        .iter()
        .position(|line| line.node.and_then(|node| node.r#ref.as_deref()) == Some(iframe_ref))
        .or_else(|| {
            let tag = format!("[ref={iframe_ref}]");
            lines.iter().position(|line| {
                js::trim_start(&line.text).starts_with("- ") && line.text.contains(&tag)
            })
        })
}

/// `/^\s*/.exec(text)[0]`: the JavaScript whitespace `text` starts with.
fn leading_space(text: &str) -> &str {
    text.strip_suffix(js::trim_start(text)).unwrap_or_default()
}
