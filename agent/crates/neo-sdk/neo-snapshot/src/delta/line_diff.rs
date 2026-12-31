use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use crate::js;

/// The most changed lines one comparison looks for. The search keeps, for each edit count `d` it
/// tries, the `2d + 1` diagonals it reached, so this bounds its memory (about 4 MB of `i32` at the
/// limit) and its time. A page that changed more than this is far past the half rule anyway, and
/// comes back whole.
const MAX_CHANGED_LINES: i32 = 1_000;

/// One line of the edit script. `before` and `after` are where the script stands in each text at
/// this line: the line's own index on its side, and on the other side the index of the next line
/// there.
#[derive(Clone, Copy, Debug)]
pub(super) struct Edit {
    pub(super) kind: EditKind,
    pub(super) before: usize,
    pub(super) after: usize,
}

/// The mark a hunk glues before the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum EditKind {
    /// ` `: in both texts.
    Same,
    /// `-`: in the earlier text only.
    Removed,
    /// `+`: in the current text only.
    Added,
}

/// `diff`: the shortest edit script from `before` to `after` (Myers' O(ND) diff), or `None` when
/// it would hold more changed lines than [`MAX_CHANGED_LINES`] or than can fit in half of `limit`
/// units, each changed line costing at least its text, its mark and a newline.
///
/// The common head and tail are matched first, since a delta usually changes one place; a page
/// that changed nearly everywhere is refused by [`identify`]'s unmatched cost before the search
/// starts. That early refusal and the half rule after the hunks are both kept, in that order:
/// some pages are decided by the first and not the second.
pub(super) fn line_diff(before: &[&str], after: &[&str], limit: usize) -> Option<Vec<Edit>> {
    let head = before
        .iter()
        .zip(after)
        .take_while(|(earlier, current)| earlier == current)
        .count();
    let rest_before = before.get(head..).unwrap_or_default();
    let rest_after = after.get(head..).unwrap_or_default();
    // Matched from the end of what the head left, so a line is never taken by both.
    let tail = rest_before
        .iter()
        .rev()
        .zip(rest_after.iter().rev())
        .take_while(|(earlier, current)| earlier == current)
        .count();
    let middle_before = rest_before
        .get(..rest_before.len() - tail)
        .unwrap_or_default();
    let middle_after = rest_after
        .get(..rest_after.len() - tail)
        .unwrap_or_default();
    // `unmatchedCost(…) > limit / 2`, in integers, with the lines numbered as well: the search
    // compares those numbers, not the text again, which is most of its work when many lines tie.
    let Identified {
        before: before_ids,
        after: after_ids,
        cost,
    } = identify(middle_before, middle_after)?;
    if 2 * cost > limit {
        return None;
    }
    let changed = middle_before.len() + middle_after.len();
    // `Math.floor(limit / 2 / (shortest + 2))`. Integer division is the same number: `limit / 2`
    // is exact as a double, and the quotient's rounding could reach the next whole number only
    // for a text of 2^52 units or more.
    let fit = middle_before
        .iter()
        .chain(middle_after)
        .map(|line| js::units(line))
        .min()
        .map_or(0, |shortest| limit / (2 * (shortest + 2)));
    let most = i32::try_from(changed.min(fit))
        .unwrap_or(MAX_CHANGED_LINES)
        .min(MAX_CHANGED_LINES);
    let middle = middle_script(&before_ids, &after_ids, head, most)?;
    let mut edits = Vec::with_capacity(head + middle.len() + tail);
    edits.extend((0..head).map(|index| Edit {
        kind: EditKind::Same,
        before: index,
        after: index,
    }));
    edits.extend(middle);
    edits.extend((0..tail).map(|index| Edit {
        kind: EditKind::Same,
        before: head + middle_before.len() + index,
        after: head + middle_after.len() + index,
    }));
    Some(edits)
}

/// A fast hasher for one comparison's line text: short keys hashed a word at a time, so numbering
/// tens of thousands of lines costs little beside the search itself.
#[derive(Default)]
struct LineHasher(u64);

impl LineHasher {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for LineHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.add(u64::from_le_bytes(*chunk));
        }
        if !rest.is_empty() {
            let mut word = [0_u8; 8];
            if let Some(prefix) = word.get_mut(..rest.len()) {
                prefix.copy_from_slice(rest);
            }
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, value: u8) {
        self.add(u64::from(value));
    }
}

/// Every line of both middles numbered by its text, and `unmatchedCost`: a lower bound on the
/// changes' length. A middle line with no equal partner left on the other side is printed as a
/// change whatever the script, at its length plus mark and newline. It costs one pass, where the
/// search would spend [`MAX_CHANGED_LINES`] rounds to learn the same.
struct Identified {
    before: Vec<u32>,
    after: Vec<u32>,
    cost: usize,
}

fn identify<'a>(before: &[&'a str], after: &[&'a str]) -> Option<Identified> {
    let mut ids: HashMap<&'a str, u32, BuildHasherDefault<LineHasher>> = HashMap::default();
    let mut lines: Vec<&'a str> = Vec::new();
    let mut left: Vec<u32> = Vec::new();
    let mut after_ids = Vec::with_capacity(after.len());
    for &line in after {
        let next = u32::try_from(lines.len()).ok()?;
        let id = if let Some(&id) = ids.get(line) {
            id
        } else {
            ids.insert(line, next);
            lines.push(line);
            left.push(0);
            next
        };
        after_ids.push(id);
        if let Some(slot) = left.get_mut(usize::try_from(id).ok()?) {
            *slot += 1;
        }
    }
    let mut before_ids = Vec::with_capacity(before.len());
    let mut cost = 0_usize;
    for &line in before {
        let next = u32::try_from(lines.len()).ok()?;
        let id = if let Some(&id) = ids.get(line) {
            id
        } else {
            ids.insert(line, next);
            lines.push(line);
            left.push(0);
            next
        };
        before_ids.push(id);
        let slot = usize::try_from(id).ok()?;
        let Some(remaining) = left.get_mut(slot) else {
            cost += js::units(line) + 2;
            continue;
        };
        if *remaining > 0 {
            *remaining -= 1;
        } else {
            cost += js::units(line) + 2;
        }
    }
    for (index, &remaining) in left.iter().enumerate() {
        if remaining > 0 {
            let line = lines.get(index).copied().unwrap_or_default();
            cost += usize::try_from(remaining).ok()? * (js::units(line) + 2);
        }
    }
    Some(Identified {
        before: before_ids,
        after: after_ids,
        cost,
    })
}

/// `middleScript`: Myers' greedy search over the middle, `offset` lines into both texts, keeping
/// each round's furthest reaches so the path can be walked back; `None` past `most` edits.
///
/// Round `d` touches only diagonals `-d` to `d` (`k = x - y`), so only those are kept, in one flat
/// array at `d * d` (the sum of the odd counts before it), diagonal `k` at key `k + d`. `reach`
/// is the TypeScript's `Int32Array`, zeroed once and never reset: every read is of a diagonal the
/// previous round wrote (`k ± 1`, of the other parity), or of the zero round 0 starts from.
///
/// The tie-break fixes the shape of every hunk: a strict `<` moves down (an insertion) only when
/// that reaches further, so a tie removes first. The middles are compared by their line numbers,
/// never by text again.
#[expect(
    clippy::indexing_slicing,
    reason = "every reach index is `most + 1 - d + 2j` plus or minus one for j in 0..=d < most, \
              inside a width of 2 * most + 3; the snake tests x < n and y < m before indexing ids"
)]
#[expect(
    clippy::many_single_char_names,
    reason = "Myers' own names, as snapshot-delta.ts and walk_back have them: n and m the \
              middles' lengths, d the round, j and k the diagonal, x and y a position in them"
)]
fn middle_script(before: &[u32], after: &[u32], offset: usize, most: i32) -> Option<Vec<Edit>> {
    // A text of more than `i32::MAX` lines cannot exist in the script engine, whose strings are
    // shorter than that many units.
    let n = i32::try_from(before.len()).ok()?;
    let m = i32::try_from(after.len()).ok()?;
    let n_usize = before.len();
    let m_usize = after.len();
    // `reach[at(k)]` is the furthest x on diagonal k; `at(k) = k + most + 1` lies in 0..width for
    // every k in -(most + 1)..=most + 1.
    let width = 2 * most + 3;
    let width_usize = usize::try_from(width).ok()?;
    let mut reach = vec![0_i32; width_usize];
    let center = usize::try_from(most + 1).ok()?;
    // One flat store for every round's reaches: round d's `2d + 1` values start at `d * d`.
    let mut flat: Vec<i32> = Vec::new();
    let mut rounds = 0_usize;
    for d in 0..=most {
        let d_usize = usize::try_from(d).ok()?;
        let base = center - d_usize;
        for j in 0..=d_usize {
            let index_k = base + 2 * j;
            // Down (an insertion) from diagonal k + 1, or right (a deletion) from k - 1.
            let down = j == 0 || (j != d_usize && reach[index_k - 1] < reach[index_k + 1]);
            let mut x = if down {
                reach[index_k + 1]
            } else {
                reach[index_k - 1] + 1
            };
            let j_i32 = i32::try_from(j).ok()?;
            let k = 2 * j_i32 - d;
            let mut y = x - k;
            let mut x_usize = usize::try_from(x).ok()?;
            let mut y_usize = usize::try_from(y).unwrap_or(0);
            while x_usize < n_usize
                && y >= 0
                && y_usize < m_usize
                && before[x_usize] == after[y_usize]
            {
                x_usize += 1;
                y += 1;
                y_usize += 1;
            }
            x = i32::try_from(x_usize).unwrap_or(n);
            reach[index_k] = x;
            if x >= n && y >= m {
                let end = base + 2 * d_usize + 1;
                flat.extend_from_slice(reach.get(base..end).unwrap_or_default());
                rounds += 1;
                return Some(walk_back(&flat, rounds, n, m, offset));
            }
        }
        let end = base + 2 * d_usize + 1;
        flat.extend_from_slice(reach.get(base..end).unwrap_or_default());
        rounds += 1;
    }
    None
}

/// The reach of diagonal `diagonal` after `round`, read from `flat`; zero when that diagonal was
/// not part of the round, as the TypeScript's zeroed array gave.
fn round_reach(flat: &[i32], round: usize, diagonal: i32) -> i32 {
    let round_i32 = i32::try_from(round).unwrap_or(i32::MAX);
    let Some(slot) = diagonal.checked_add(round_i32) else {
        return 0;
    };
    if slot < 0 || slot > 2 * round_i32 {
        return 0;
    }
    let offset = round
        .saturating_mul(round)
        .saturating_add(usize::try_from(slot).unwrap_or(0));
    flat.get(offset).copied().unwrap_or_default()
}

/// `walkBack`: the edit script from the rounds' reaches, walked from the end back to the start.
#[expect(
    clippy::many_single_char_names,
    reason = "Myers' own names, as snapshot-delta.ts has them: x and y in the two middles, k the \
              diagonal, n and m their lengths; the port is read beside it"
)]
fn walk_back(flat: &[i32], rounds: usize, n: i32, m: i32, offset: usize) -> Vec<Edit> {
    let edit = |kind, x: i32, y: i32| Edit {
        kind,
        before: offset.saturating_add(index(x)),
        after: offset.saturating_add(index(y)),
    };
    let mut reversed: Vec<Edit> = Vec::new();
    let mut x = n;
    let mut y = m;
    let last = i32::try_from(rounds).unwrap_or_default() - 1;
    for d in (1..=last).rev() {
        let k = x - y;
        // Round d - 1 kept diagonals -(d - 1) to d - 1; a step into round d came from one of them.
        let previous = index(d - 1);
        let down = k == -d
            || (k != d && round_reach(flat, previous, k - 1) < round_reach(flat, previous, k + 1));
        let from_k = if down { k + 1 } else { k - 1 };
        let from_x = round_reach(flat, previous, from_k);
        let from_y = from_x - from_k;
        while x > (if down { from_x } else { from_x + 1 })
            && y > (if down { from_y + 1 } else { from_y })
        {
            x -= 1;
            y -= 1;
            reversed.push(edit(EditKind::Same, x, y));
        }
        if down {
            y -= 1;
            reversed.push(edit(EditKind::Added, x, y));
        } else {
            x -= 1;
            reversed.push(edit(EditKind::Removed, x, y));
        }
    }
    // Round 0 is only the snake down the main diagonal. Kept as the TypeScript has it, though no
    // input reaches it: the head was matched first, so that snake is empty.
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        reversed.push(edit(EditKind::Same, x, y));
    }
    reversed.reverse();
    reversed
}

/// A position or a diagonal's slot as an index; never negative where the search uses it, and
/// `usize::MAX`, outside every slice, if it were.
fn index(value: i32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}
