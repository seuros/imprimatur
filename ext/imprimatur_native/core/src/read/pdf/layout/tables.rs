//! Coordinate-based PDF table recovery: ruled grids (Tier 1) and horizontal-rule
//! or whitespace-aligned tables (Tier 2), producing [`Grid`] blocks with page
//! bounds while leaving prose and two-column layouts untouched.

mod horizontal;
mod projection;
mod ruled;
mod stream;
#[cfg(test)]
mod tests;

use super::super::content::PageText;
use super::bidi::Scratch;
use super::columns::Positioned;
use super::{attach_superscript, format_line_text, row_end};
use crate::read::content::{Grid, Value};

/// A table detected on an upright PDF page, in the displayed page frame (`y`
/// upward from bottom-left).
#[derive(Debug, Clone)]
pub struct PageTable {
    pub grid: Grid,
    pub top_y: f64,
    pub bottom_y: f64,
    pub left: f64,
    pub right: f64,
    pub font_size: f64,
    pub char_count: usize,
}

/// Pass 1 + 2 (runs before two-column prose splitting): extracts ruled grid
/// tables, horizontal-rule (`booktabs`) tables, and 3+ column borderless tables.
pub(super) fn extract_primary<'p>(
    page: &'p PageText,
    glyphs: &[Positioned<'p>],
    used: &mut [bool],
    right_to_left: bool,
) -> Vec<PageTable> {
    let mut tables = if page.rules.is_empty() || glyphs.is_empty() {
        Vec::new()
    } else {
        let (horiz, vert) = ruled::split_and_merge(&page.rules);
        let mut found = ruled::extract_ruled(page, glyphs, used, &horiz, &vert, right_to_left);
        found.extend(horizontal::extract_horizontal_rule_tables(
            page,
            glyphs,
            used,
            &horiz,
            right_to_left,
        ));
        found
    };
    tables.extend(stream::extract_borderless(page, glyphs, used, 3, right_to_left));
    tables.sort_by(|a, b| b.top_y.total_cmp(&a.top_y));
    tables
}

/// Returns the `(start, end)` sub-slice bounds of `glyphs` (sorted descending by
/// `y`) whose baseline sits inside `[bottom_y - pad, top_y + pad]`.
pub(super) fn y_band_range(
    glyphs: &[Positioned<'_>],
    top_y: f64,
    bottom_y: f64,
    pad: f64,
) -> std::ops::Range<usize> {
    let hi = top_y + pad;
    let lo = bottom_y - pad;
    let start = glyphs.partition_point(|&(_, y, _)| y > hi);
    let len = glyphs[start..].partition_point(|&(_, y, _)| y >= lo);
    start..(start + len)
}

/// Formats populated `(row, col)` glyph buckets into a validated [`Grid`]
/// plus its dominant font size and character count for document body sizing.
pub(super) fn build_grid_from_cells<'p>(
    page: &'p PageText,
    cells: &mut [Vec<Vec<Positioned<'p>>>],
    right_to_left: bool,
) -> Option<(Grid, f64, usize)> {
    let num_cols = cells.first().map_or(0, Vec::len);
    if num_cols < 2 || cells.len() < 2 {
        return None;
    }

    let mut grid = Grid::default();
    let mut pieces = Vec::new();
    let mut scratch = Scratch::default();
    let mut line_buf = String::new();
    let mut sizes = Vec::new();
    let mut char_count = 0_usize;
    let mut populated_rows = 0_usize;
    let mut used_cols = vec![false; num_cols];
    let mut total_cells = 0_usize;
    let mut row_out = 0_u32;

    for row in cells.iter_mut() {
        let mut row_has_text = false;
        for (col_idx, cell_glyphs) in row.iter_mut().enumerate() {
            if cell_glyphs.is_empty() {
                continue;
            }
            for &(_, _, glyph) in cell_glyphs.iter() {
                sizes.push(glyph.size);
            }
            let target_col = if right_to_left { num_cols - 1 - col_idx } else { col_idx };
            format_cell_text(
                page,
                cell_glyphs,
                right_to_left,
                &mut pieces,
                &mut scratch,
                &mut line_buf,
                grid.buffer(),
            );
            let before = grid.cells().len();
            grid.end_cell(row_out, u32::try_from(target_col).unwrap_or(u32::MAX), Value::Text);
            if grid.cells().len() > before {
                if let Some(cell) = grid.cells().last() {
                    char_count += grid.text(cell).len();
                }
                row_has_text = true;
                used_cols[target_col] = true;
                total_cells += 1;
            }
        }
        if row_has_text {
            populated_rows += 1;
            row_out += 1;
        }
    }

    let populated_cols = used_cols.into_iter().filter(|&used| used).count();
    if populated_rows < 2 || populated_cols < 2 || total_cells < 3 {
        return None;
    }
    sizes.sort_by(f64::total_cmp);
    let font_size = sizes.get(sizes.len() / 2).copied().unwrap_or(0.0);
    Some((grid.finish(), font_size, char_count))
}

fn format_cell_text<'p>(
    page: &'p PageText,
    glyphs: &mut [Positioned<'p>],
    right_to_left: bool,
    pieces: &mut Vec<&'p str>,
    scratch: &mut Scratch,
    line_buf: &mut String,
    out: &mut String,
) {
    glyphs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.total_cmp(&b.0)));
    let mut start = 0;
    let mut prev: Option<(f64, f64)> = None;
    while start < glyphs.len() {
        let mut end = row_end(glyphs, start);
        if let Some(merged) = attach_superscript(glyphs, start, end) {
            end = merged;
        }
        let row = &mut glyphs[start..end];
        row.sort_by(|a, b| a.0.total_cmp(&b.0));
        line_buf.clear();
        let metrics = format_line_text(page, row, right_to_left, pieces, scratch, line_buf);
        if !line_buf.is_empty() {
            if let Some((prev_y, prev_size)) = prev {
                let joined_hyphen = out.ends_with('-') && {
                    let mut before = out.chars().rev().skip(1);
                    before.next().is_some_and(char::is_lowercase)
                        && line_buf.chars().next().is_some_and(char::is_lowercase)
                };
                if joined_hyphen {
                    out.pop();
                } else if prev_y - metrics.y > 1.55 * prev_size.max(metrics.size).max(1.0) {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            out.push_str(line_buf);
            prev = Some((metrics.y, metrics.size));
        }
        start = end;
    }
}
