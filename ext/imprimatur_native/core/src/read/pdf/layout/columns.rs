//! Two-column page detection and column-wise reading order for upright text.
//!
//! Academic papers, patents and newsletters set two columns side by side at
//! matching baselines. Without splitting across the gutter, baseline grouping
//! glues left and right lines together. Single-column pages and key-value
//! tables (narrow columns separated by a wide empty gap) keep their original
//! row order.

#[cfg(test)]
mod tests;

use std::ops::Range;

use super::super::content::Glyph;
use super::{EDGE, row_end};

/// A glyph with its coordinates in the upright page frame.
pub(super) type Positioned<'g> = (f64, f64, &'g Glyph);

/// A vertical gutter splitting an upright page into two prose columns.
#[derive(Debug, Clone, Copy)]
pub(super) struct Gutter {
    pub x: f64,
    pub min_gap: f64,
    pub top_y: f64,
    pub bottom_y: f64,
}

/// Ordered groups of upright glyphs to lay out as lines: either a full-width
/// spanning group or one column's glyphs in reading order.
pub(super) fn split_groups<'g>(
    glyphs: &[Positioned<'g>],
    page_width: f64,
    page_height: f64,
    right_to_left: bool,
) -> Option<Vec<Vec<Positioned<'g>>>> {
    let gutter = detect_gutter(glyphs, page_width, page_height)?;
    let top_margin = page_height * (1.0 - EDGE);
    let bottom_margin = page_height * EDGE;
    let span_reach = page_width * 0.12;
    let max_gutter = (page_width * MAX_GUTTER_SHARE).max(gutter.min_gap);

    let mut groups: Vec<Vec<Positioned<'g>>> = Vec::new();
    let mut left_col: Vec<Positioned<'g>> = Vec::new();
    let mut right_col: Vec<Positioned<'g>> = Vec::new();

    let flush_columns = |groups: &mut Vec<Vec<Positioned<'g>>>,
                         left: &mut Vec<Positioned<'g>>,
                         right: &mut Vec<Positioned<'g>>| {
        let (first, second) = if right_to_left { (right, left) } else { (left, right) };
        if !first.is_empty() {
            groups.push(std::mem::take(first));
        }
        if !second.is_empty() {
            groups.push(std::mem::take(second));
        }
    };

    let mut start = 0;
    while start < glyphs.len() {
        let end = row_end(glyphs, start);
        let row = &glyphs[start..end];
        let (_, y, _) = row[0];
        let in_margin = y > top_margin || y < bottom_margin;
        let outside_columns = y > gutter.top_y || y < gutter.bottom_y;
        let margin_header_footer = in_margin && !is_tight_split_row(row, gutter, max_gutter);

        if margin_header_footer || outside_columns || is_spanning_row(row, gutter, span_reach) {
            flush_columns(&mut groups, &mut left_col, &mut right_col);
            groups.push(row.to_vec());
        } else {
            for &item in row {
                if is_left(item, gutter) {
                    left_col.push(item);
                } else {
                    right_col.push(item);
                }
            }
        }
        start = end;
    }
    flush_columns(&mut groups, &mut left_col, &mut right_col);
    Some(groups)
}

const MIN_SPLIT_ROWS: usize = 5;
const MIN_PROSE_ROWS: usize = 3;
const MIN_SPLIT_RATIO_NUM: usize = 72;
const MIN_SPLIT_RATIO_DEN: usize = 100;
const MIN_COLUMN_WIDTH_SHARE: f64 = 0.20;
const MIN_COLUMN_GLYPHS: usize = 8;
const MAX_GUTTER_SHARE: f64 = 0.16;
const SEARCH_LOW_SHARE: f64 = 0.38;
const SEARCH_HIGH_SHARE: f64 = 0.62;
const STRADDLE_MARGIN: f64 = 2.0;
const ROW_WORD_GAP_FACTOR: f64 = 0.85;

struct RowSummary {
    y: f64,
    first_l: f64,
    last_r: f64,
    gaps: Range<usize>,
}

struct Gap {
    left_end: f64,
    right_start: f64,
    left_n: usize,
    right_n: usize,
}

fn detect_gutter(glyphs: &[Positioned<'_>], page_width: f64, page_height: f64) -> Option<Gutter> {
    if page_width <= 1.0 || page_height <= 1.0 {
        return None;
    }
    let body_min_y = page_height * 0.03;
    let body_max_y = page_height * 0.95;

    let mut body: Vec<Positioned<'_>> = Vec::with_capacity(glyphs.len());
    let mut sizes: Vec<f64> = Vec::with_capacity(glyphs.len());
    let mut body_chars = 0_usize;
    for &item @ (x, y, glyph) in glyphs {
        if glyph.width > 0.0 && y >= body_min_y && y <= body_max_y && x >= 0.0 && x < page_width {
            body.push(item);
            sizes.push(glyph.size);
            body_chars += glyph.text.len();
        }
    }
    if body_chars < MIN_SPLIT_ROWS * 4 {
        return None;
    }

    sizes.sort_by(f64::total_cmp);
    let body_size = sizes[sizes.len() / 2].max(1.0);
    let min_gutter = (body_size * 0.9).max(8.0);
    let max_gutter = (page_width * MAX_GUTTER_SHARE).max(min_gutter);
    let min_col_width = page_width * MIN_COLUMN_WIDTH_SHARE;
    let search_low = page_width * SEARCH_LOW_SHARE;
    let search_high = page_width * SEARCH_HIGH_SHARE;

    let (rows, gaps, rows_with_gap) = collect_rows(&body, min_gutter, search_low, search_high);
    if rows_with_gap < MIN_SPLIT_ROWS {
        return None;
    }

    let mut candidates: Vec<f64> = gaps
        .iter()
        .map(|gap| f64::midpoint(gap.left_end, gap.right_start).clamp(search_low, search_high))
        .collect();
    candidates.sort_by(f64::total_cmp);
    candidates.dedup_by(|a, b| (*a - *b).abs() < 1.0);

    let center = page_width * 0.5;
    let mut best: Option<(usize, f64, f64, Gutter)> = None;
    for cand_x in candidates {
        if let Some((split_rows, gutter)) = evaluate_candidate(
            &rows,
            &gaps,
            cand_x,
            max_gutter,
            min_col_width,
            body_min_y,
            body_max_y,
        ) {
            let center_dist = (gutter.x - center).abs();
            let better = match best {
                None => true,
                Some((best_rows, best_gap, best_dist, _)) => {
                    split_rows > best_rows
                        || (split_rows == best_rows && gutter.min_gap > best_gap + 0.5)
                        || (split_rows == best_rows
                            && (gutter.min_gap - best_gap).abs() <= 0.5
                            && center_dist < best_dist)
                }
            };
            if better {
                best = Some((split_rows, gutter.min_gap, center_dist, gutter));
            }
        }
    }
    best.map(|(_, _, _, gutter)| gutter)
}

fn collect_rows(
    body: &[Positioned<'_>],
    min_gutter: f64,
    search_low: f64,
    search_high: f64,
) -> (Vec<RowSummary>, Vec<Gap>, usize) {
    let mut rows: Vec<RowSummary> = Vec::new();
    let mut gaps: Vec<Gap> = Vec::new();
    let mut spans: Vec<(f64, f64, usize)> = Vec::new();
    let mut row_sizes: Vec<f64> = Vec::new();
    let mut rows_with_gap = 0_usize;

    let mut start = 0;
    while start < body.len() {
        let end = row_end(body, start);
        let slice = &body[start..end];
        let total_chars: usize = slice.iter().map(|&(_, _, g)| g.text.len()).sum();
        if total_chars >= 4 && slice.len() >= 2 {
            row_sizes.clear();
            row_sizes.extend(slice.iter().map(|&(_, _, g)| g.size));
            row_sizes.sort_by(f64::total_cmp);
            let row_size = row_sizes[row_sizes.len() / 2].max(1.0);
            let row_min_gap = min_gutter.max(row_size * ROW_WORD_GAP_FACTOR);
            spans.clear();
            spans.extend(slice.iter().map(|&(x, _, g)| (x, x + g.width, g.text.len())));
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            let first_l = spans[0].0;
            let last_r = spans.iter().map(|&(_, r, _)| r).fold(f64::MIN, f64::max);
            let gap_start = gaps.len();
            let mut prefix_max_r = spans[0].1;
            let mut prefix_chars = spans[0].2;
            for &(next_l, next_r, chars) in spans.iter().skip(1) {
                if next_l - prefix_max_r >= row_min_gap
                    && prefix_max_r + STRADDLE_MARGIN <= search_high
                    && next_l - STRADDLE_MARGIN >= search_low
                {
                    gaps.push(Gap {
                        left_end: prefix_max_r,
                        right_start: next_l,
                        left_n: prefix_chars,
                        right_n: total_chars - prefix_chars,
                    });
                }
                prefix_max_r = prefix_max_r.max(next_r);
                prefix_chars += chars;
            }
            if gaps.len() > gap_start {
                rows_with_gap += 1;
            }
            rows.push(RowSummary { y: slice[0].1, first_l, last_r, gaps: gap_start..gaps.len() });
        }
        start = end;
    }
    (rows, gaps, rows_with_gap)
}

fn evaluate_candidate(
    rows: &[RowSummary],
    gaps: &[Gap],
    cand_x: f64,
    max_gutter: f64,
    min_col_width: f64,
    body_min_y: f64,
    body_max_y: f64,
) -> Option<(usize, Gutter)> {
    let mut split_rows = 0_usize;
    let mut crossing_ys: Vec<f64> = Vec::new();
    let mut prose_rows = 0_usize;
    let mut tight_left_max = f64::MIN;
    let mut tight_right_min = f64::MAX;
    let mut min_gap = f64::MAX;
    let mut split_max_y = f64::MIN;
    let mut split_min_y = f64::MAX;

    for row in rows {
        if row.first_l >= cand_x - 12.0 || row.last_r <= cand_x + 12.0 {
            continue;
        }
        let matching = gaps[row.gaps.clone()].iter().find(|gap| {
            gap.left_end <= cand_x - STRADDLE_MARGIN && gap.right_start >= cand_x + STRADDLE_MARGIN
        });
        let Some(gap) = matching else {
            crossing_ys.push(row.y);
            continue;
        };
        let width = gap.right_start - gap.left_end;
        split_rows += 1;
        min_gap = min_gap.min(width);
        tight_left_max = tight_left_max.max(gap.left_end);
        tight_right_min = tight_right_min.min(gap.right_start);
        split_max_y = split_max_y.max(row.y);
        split_min_y = split_min_y.min(row.y);
        let left_wide =
            gap.left_end - row.first_l >= min_col_width && gap.left_n >= MIN_COLUMN_GLYPHS;
        let right_wide =
            row.last_r - gap.right_start >= min_col_width && gap.right_n >= MIN_COLUMN_GLYPHS;
        if left_wide && right_wide {
            prose_rows += 1;
        }
    }

    let both_sides = split_rows + crossing_ys.len();
    if split_rows < MIN_SPLIT_ROWS
        || prose_rows < MIN_PROSE_ROWS
        || split_rows * MIN_SPLIT_RATIO_DEN < both_sides * MIN_SPLIT_RATIO_NUM
        || min_gap > max_gutter
        || tight_right_min <= tight_left_max
    {
        return None;
    }

    let mut top_y = body_max_y;
    let mut bottom_y = body_min_y;
    for y in crossing_ys {
        if y > split_max_y + 4.0 {
            top_y = top_y.min(y - 2.0);
        } else if y < split_min_y - 4.0 {
            bottom_y = bottom_y.max(y + 2.0);
        }
    }

    let gutter_x = f64::midpoint(tight_left_max, tight_right_min);
    Some((split_rows, Gutter { x: gutter_x, min_gap, top_y, bottom_y }))
}

/// Whether a glyph's centre sits left of the gutter.
fn is_left(item: Positioned<'_>, gutter: Gutter) -> bool {
    item.2.width.mul_add(0.5, item.0) <= gutter.x
}

fn is_spanning_row(row: &[Positioned<'_>], gutter: Gutter, span_reach: f64) -> bool {
    let mut min_l = f64::MAX;
    let mut max_r = f64::MIN;
    let mut left_end = f64::MIN;
    let mut right_start = f64::MAX;
    let mut row_sizes: Vec<f64> = Vec::with_capacity(row.len());
    let mut straddles = false;

    for &(x, _, glyph) in row {
        let right = x + glyph.width;
        min_l = min_l.min(x);
        max_r = max_r.max(right);
        row_sizes.push(glyph.size);
        if x < gutter.x + STRADDLE_MARGIN && right > gutter.x - STRADDLE_MARGIN {
            straddles = true;
        } else if is_left((x, 0.0, glyph), gutter) {
            left_end = left_end.max(right);
        } else {
            right_start = right_start.min(x);
        }
    }

    if min_l > gutter.x - span_reach || max_r < gutter.x + span_reach {
        return false;
    }
    row_sizes.sort_by(f64::total_cmp);
    let row_size = row_sizes.get(row_sizes.len() / 2).copied().unwrap_or(1.0).max(1.0);
    let min_gap = (gutter.min_gap * 0.6).max(row_size * ROW_WORD_GAP_FACTOR);
    let narrow_gap =
        left_end > f64::MIN && right_start < f64::MAX && right_start - left_end < min_gap;
    straddles || narrow_gap
}

fn is_tight_split_row(row: &[Positioned<'_>], gutter: Gutter, max_gutter: f64) -> bool {
    let mut left_end = f64::MIN;
    let mut right_start = f64::MAX;
    for &(x, _, glyph) in row {
        let right = x + glyph.width;
        if x < gutter.x + STRADDLE_MARGIN && right > gutter.x - STRADDLE_MARGIN {
            return false;
        }
        if is_left((x, 0.0, glyph), gutter) {
            left_end = left_end.max(right);
        } else {
            right_start = right_start.min(x);
        }
    }
    if left_end > f64::MIN && right_start < f64::MAX {
        let gap = right_start - left_end;
        gap >= gutter.min_gap * 0.6 && gap <= max_gutter
    } else {
        // A single-side continuation line inside the column body (for example
        // the last short line of a column) stays inside its column.
        row.iter().map(|&(_, _, g)| g.text.len()).sum::<usize>() >= MIN_COLUMN_GLYPHS
    }
}
