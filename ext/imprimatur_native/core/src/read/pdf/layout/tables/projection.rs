//! Row segmentation, X-axis column projection, and cell assignment shared by
//! horizontal-rule (`booktabs`) and borderless PDF tables.

use super::super::super::content::PageText;
use super::super::{attach_superscript, row_end};
use super::Positioned;

pub(super) struct Row<'g> {
    pub y: f64,
    pub size: f64,
    pub glyph_indices: Vec<usize>,
    pub segments: Vec<Segment<'g>>,
    pub is_dot_leader: bool,
}

impl Row<'_> {
    pub(super) fn span_width(&self) -> f64 {
        let left = self.segments.first().map_or(0.0, |seg| seg.left);
        let right = self.segments.last().map_or(0.0, |seg| seg.right);
        (right - left).max(0.0)
    }

    /// True if a single contiguous word in this row straddles a discovered
    /// column boundary (no inter-word gap near the split), typical of prose or
    /// pseudocode inside horizontal rules rather than tabular cells.
    pub(super) fn crosses_columns_without_gap(&self, columns: &[(f64, f64)]) -> bool {
        for &(split_x, _) in columns.iter().skip(1) {
            let (mut has_left, mut has_right) = (false, false);
            let (mut left_max, mut right_min) = (f64::MIN, f64::MAX);
            for seg in &self.segments {
                for &(x, _, glyph) in &seg.glyphs {
                    if glyph.width.mul_add(0.5, x) < split_x {
                        has_left = true;
                        left_max = left_max.max(x + glyph.width);
                    } else {
                        has_right = true;
                        right_min = right_min.min(x);
                    }
                }
            }
            if has_left && has_right && right_min - left_max <= 0.30 * self.size {
                return true;
            }
        }
        false
    }
}

pub(super) struct Segment<'g> {
    pub left: f64,
    pub right: f64,
    pub words: usize,
    pub glyphs: Vec<Positioned<'g>>,
}

/// Splits upright glyphs (already sorted descending by `y`, ascending by `x`)
/// into baseline rows and cell segments separated by horizontal gaps wider than
/// `max(row_size * gap_factor, min_gap)`.
pub(super) fn build_rows<'g>(
    pool: &[(usize, Positioned<'g>)],
    page: &PageText,
    gap_factor: f64,
    min_gap: f64,
) -> Vec<Row<'g>> {
    let plain: Vec<Positioned<'g>> = pool.iter().map(|&(_, item)| item).collect();
    let mut rows = Vec::new();
    let mut row_items: Vec<(usize, Positioned<'g>)> = Vec::new();
    let mut sizes: Vec<f64> = Vec::new();
    let mut start = 0;
    while start < plain.len() {
        let mut end = row_end(&plain, start);
        if let Some(merged) = attach_superscript(&plain, start, end) {
            end = merged;
        }
        // Merge a trailing sub-row whose base baseline still sits on the same
        // visual line (e.g., math `±std` glyphs after a raised footnote number).
        let mut row_max_size =
            plain[start..end].iter().map(|&(_, _, glyph)| glyph.size).fold(1.0_f64, f64::max);
        while end < plain.len() {
            if plain[start].1 - plain[end].1 > row_max_size * 1.1 {
                break;
            }
            let row_base_y = base_baseline(&plain[start..end], &mut sizes);
            let next_end = row_end(&plain, end);
            let next_base_y = base_baseline(&plain[end..next_end], &mut sizes);
            let next_max = plain[end..next_end]
                .iter()
                .map(|&(_, _, glyph)| glyph.size)
                .fold(row_max_size, f64::max);
            if (row_base_y - next_base_y).abs() <= 0.35 * next_max {
                end = next_end;
                row_max_size = next_max;
            } else {
                break;
            }
        }
        row_items.clear();
        row_items.extend_from_slice(&pool[start..end]);
        row_items.sort_by(|a, b| a.1.0.total_cmp(&b.1.0));
        rows.push(build_single_row(&row_items, page, gap_factor, min_gap, &mut sizes));
        start = end;
    }
    rows
}

/// Discovers column `(left, right)` intervals by locating vertical whitespace
/// gutters crossed by at most `max_cross_ratio` of multi-segment rows.
pub(super) fn detect_columns(
    rows: &[Row<'_>],
    min_gutter: f64,
    max_cross_ratio: f64,
) -> Option<Vec<(f64, f64)>> {
    let multi: Vec<&Row<'_>> = rows.iter().filter(|row| row.segments.len() >= 2).collect();
    if multi.len() < 2 {
        return None;
    }
    let mut events: Vec<(f64, i32)> = Vec::new();
    let (mut min_x, mut max_x) = (f64::MAX, f64::MIN);
    for row in &multi {
        for seg in &row.segments {
            if seg.right <= seg.left {
                continue;
            }
            min_x = min_x.min(seg.left);
            max_x = max_x.max(seg.right);
            events.push((seg.left, 1));
            events.push((seg.right, -1));
        }
    }
    if events.is_empty() || max_x <= min_x {
        return None;
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

    #[expect(clippy::cast_precision_loss, reason = "row count is small")]
    #[expect(clippy::cast_possible_truncation, reason = "bounded non-negative")]
    let max_cross = ((multi.len() as f64) * max_cross_ratio).floor() as i32;

    let mut gutters = Vec::new();
    let mut active = 0_i32;
    let mut gap_start: Option<f64> = None;
    for &(x, delta) in &events {
        let prev = active;
        active += delta;
        if prev > max_cross && active <= max_cross && x > min_x + 2.0 {
            gap_start = Some(x);
        } else if prev <= max_cross
            && active > max_cross
            && let Some(start_x) = gap_start.take()
            && x - start_x >= min_gutter
        {
            gutters.push(f64::midpoint(start_x, x));
        }
    }
    if gutters.is_empty() {
        return None;
    }

    let mut cols = Vec::with_capacity(gutters.len() + 1);
    let mut prev = min_x;
    for split in gutters {
        cols.push((prev, split));
        prev = split;
    }
    cols.push((prev, max_x));
    Some(cols)
}

/// Places each row's segments into matching column bands, merging tight
/// single-cell wrapped continuation lines into the preceding row's cell.
pub(super) fn assign_rows_to_columns<'g>(
    rows: &[Row<'g>],
    columns: &[(f64, f64)],
    row_rules: Option<&[f64]>,
) -> Vec<Vec<Vec<Positioned<'g>>>> {
    let num_cols = columns.len();
    let mut out: Vec<Vec<Vec<Positioned<'g>>>> = Vec::with_capacity(rows.len());
    let mut prev_y: Option<f64> = None;
    let mut prev_size = 10.0_f64;

    for row in rows {
        let single_continuation = row.segments.len() == 1
            && !out.is_empty()
            && prev_y.is_some_and(|py| {
                let dy = py - row.y;
                dy > 0.0
                    && dy <= prev_size.max(row.size) * 1.35
                    && !rule_between(row_rules, py, row.y)
            });

        if single_continuation && let Some(last_row) = out.last_mut() {
            let seg = &row.segments[0];
            let col = best_column(columns, seg.left, seg.right);
            if !last_row[col].is_empty() {
                last_row[col].extend(seg.glyphs.iter().copied());
                prev_y = Some(row.y);
                prev_size = row.size;
                continue;
            }
        }

        let mut grid_row: Vec<Vec<Positioned<'g>>> = vec![Vec::new(); num_cols];
        for seg in &row.segments {
            assign_segment_to_columns(seg, row.size, columns, &mut grid_row);
        }
        out.push(grid_row);
        prev_y = Some(row.y);
        prev_size = row.size;
    }
    out
}

fn base_baseline(items: &[Positioned<'_>], sizes: &mut Vec<f64>) -> f64 {
    sizes.clear();
    sizes.extend(items.iter().map(|&(_, _, glyph)| glyph.size));
    sizes.sort_by(f64::total_cmp);
    let med = sizes[sizes.len() / 2];
    items.iter().find(|&&(_, _, glyph)| glyph.size >= med * 0.85).map_or(items[0].1, |&(_, y, _)| y)
}

fn build_single_row<'g>(
    row_items: &[(usize, Positioned<'g>)],
    page: &PageText,
    gap_factor: f64,
    min_gap: f64,
    sizes: &mut Vec<f64>,
) -> Row<'g> {
    sizes.clear();
    sizes.extend(row_items.iter().map(|&(_, (_, _, glyph))| glyph.size));
    sizes.sort_by(f64::total_cmp);
    let row_size = sizes[sizes.len() / 2].max(1.0);
    let seg_gap = (row_size * gap_factor).max(min_gap);
    let base_y = row_items
        .iter()
        .find(|&&(_, (_, _, glyph))| glyph.size >= row_size * 0.85)
        .map_or(row_items[0].1.1, |&(_, (_, y, _))| y);

    let mut segments: Vec<Segment<'g>> = Vec::new();
    let mut cur_glyphs: Vec<Positioned<'g>> = Vec::new();
    let mut cur_left = row_items[0].1.0;
    let mut cur_right = row_items[0].1.0 + row_items[0].1.2.width;
    let (mut cur_words, mut dot_run, mut max_dots) = (0_usize, 0_usize, 0_usize);
    let mut prev_was_space = true;

    for &(_, item @ (x, _, glyph)) in row_items {
        let text = &page.text[glyph.text.start as usize..glyph.text.end as usize];
        let is_space = text.trim().is_empty();
        for ch in text.chars() {
            if ch == '.' || ch == '\u{2026}' {
                dot_run += 1;
                max_dots = max_dots.max(dot_run);
            } else if ch != ' ' {
                dot_run = 0;
            }
        }
        if cur_glyphs.is_empty() {
            cur_words = usize::from(!is_space);
            prev_was_space = is_space;
        } else {
            let gap = x - cur_right;
            if gap >= seg_gap {
                segments.push(Segment {
                    left: cur_left,
                    right: cur_right,
                    words: cur_words.max(1),
                    glyphs: std::mem::take(&mut cur_glyphs),
                });
                cur_left = x;
                cur_right = x + glyph.width;
                cur_words = usize::from(!is_space);
                prev_was_space = is_space;
            } else if !is_space && (prev_was_space || gap > 0.18 * row_size) {
                cur_words += 1;
                prev_was_space = false;
            } else {
                prev_was_space = is_space;
            }
        }
        cur_right = cur_right.max(x + glyph.width);
        cur_glyphs.push(item);
    }
    if !cur_glyphs.is_empty() {
        segments.push(Segment {
            left: cur_left,
            right: cur_right,
            words: cur_words.max(1),
            glyphs: cur_glyphs,
        });
    }

    let glyph_indices = row_items.iter().map(|&(idx, _)| idx).collect();
    Row { y: base_y, size: row_size, glyph_indices, segments, is_dot_leader: max_dots >= 4 }
}

/// Splits a segment across discovered column boundaries whenever a real word
/// gap (`>= 0.35 * row_size`) sits near the boundary, while keeping single
/// unbroken super-header words centered over a boundary intact in one cell.
fn assign_segment_to_columns<'g>(
    seg: &Segment<'g>,
    row_size: f64,
    columns: &[(f64, f64)],
    grid_row: &mut [Vec<Positioned<'g>>],
) {
    let first_col = best_column(columns, seg.left, seg.left);
    let last_col = best_column(columns, seg.right, seg.right);
    if first_col == last_col {
        grid_row[first_col].extend(seg.glyphs.iter().copied());
        return;
    }
    let split_gap = (row_size * 0.35).max(2.5);
    let mut chunk_start = 0;
    let mut prev_right = seg.glyphs[0].0 + seg.glyphs[0].2.width;
    for idx in 1..seg.glyphs.len() {
        let (x, _, glyph) = seg.glyphs[idx];
        if x - prev_right >= split_gap {
            let chunk = &seg.glyphs[chunk_start..idx];
            let c_right = chunk.iter().map(|&(gx, _, g)| gx + g.width).fold(f64::MIN, f64::max);
            let col = best_column(columns, chunk[0].0, c_right);
            grid_row[col].extend(chunk.iter().copied());
            chunk_start = idx;
            prev_right = x + glyph.width;
        } else {
            prev_right = prev_right.max(x + glyph.width);
        }
    }
    let chunk = &seg.glyphs[chunk_start..];
    let col = if chunk_start == 0 {
        best_column(columns, seg.left, seg.right)
    } else {
        let c_right = chunk.iter().map(|&(gx, _, g)| gx + g.width).fold(f64::MIN, f64::max);
        best_column(columns, chunk[0].0, c_right)
    };
    grid_row[col].extend(chunk.iter().copied());
}

fn best_column(columns: &[(f64, f64)], left: f64, right: f64) -> usize {
    let mid = f64::midpoint(left, right);
    for (idx, &(c_left, c_right)) in columns.iter().enumerate() {
        if mid >= c_left && mid <= c_right {
            return idx;
        }
    }
    columns
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            (mid - f64::midpoint(a.0, a.1)).abs().total_cmp(&(mid - f64::midpoint(b.0, b.1)).abs())
        })
        .map_or(0, |(idx, _)| idx)
}

fn rule_between(row_rules: Option<&[f64]>, upper_y: f64, lower_y: f64) -> bool {
    row_rules.is_some_and(|rules| rules.iter().any(|&y| y < upper_y && y > lower_y))
}
