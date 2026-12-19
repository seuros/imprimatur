//! Borderless multi-column (`>= 3` columns) PDF table detection via X-axis
//! projection, skipping regions overlaid with dense vector charts or diagrams.

use super::super::super::content::PageText;
use super::super::EDGE;
use super::projection::{Row, Segment, assign_rows_to_columns, build_rows, detect_columns};
use super::{PageTable, Positioned, build_grid_from_cells, y_band_range};

/// Extracts borderless whitespace-aligned tables with at least `min_cols`
/// columns from unused upright non-margin glyphs.
pub(super) fn extract_borderless<'p>(
    page: &'p PageText,
    glyphs: &[Positioned<'p>],
    used: &mut [bool],
    min_cols: usize,
    right_to_left: bool,
) -> Vec<PageTable> {
    let height = page.size.1.max(1.0);
    let top_margin = height * (1.0 - EDGE);
    let bot_margin = height * EDGE;

    let range = y_band_range(glyphs, top_margin, bot_margin, 0.0);
    if !has_candidate_row(glyphs, range.clone(), used, min_cols) {
        return Vec::new();
    }
    let pool: Vec<(usize, Positioned<'p>)> =
        range.filter(|&idx| !used[idx]).map(|idx| (idx, glyphs[idx])).collect();
    if pool.len() < 6 {
        return Vec::new();
    }

    let rows = build_rows(&pool, page, 1.65, 10.5);
    if rows.len() < 3 || !rows.iter().any(|row| row.segments.len() >= min_cols) {
        return Vec::new();
    }

    let mut tables = Vec::new();
    let mut start = 0;
    while start < rows.len() {
        if rows[start].segments.len() < 2 || rows[start].is_dot_leader {
            start += 1;
            continue;
        }
        let end = extend_borderless_run(&rows, start);
        if !rows[start..end].iter().any(|row| row.segments.len() >= min_cols) {
            start = end;
            continue;
        }
        if let Some(table) = try_borderless_run(page, &rows[start..end], min_cols, right_to_left) {
            for row in &rows[start..end] {
                for &idx in &row.glyph_indices {
                    used[idx] = true;
                }
            }
            tables.push(table);
            start = end;
        } else {
            start += 1;
        }
    }
    tables
}

fn extend_borderless_run(rows: &[Row<'_>], start: usize) -> usize {
    let mut end = start + 1;
    while end < rows.len() {
        let prev = &rows[end - 1];
        let curr = &rows[end];
        let dy = prev.y - curr.y;
        let max_gap = prev.size.max(curr.size).max(1.0) * 3.0;
        if dy < 0.0 || dy > max_gap || curr.is_dot_leader {
            break;
        }
        if curr.segments.len() >= 2 {
            end += 1;
            continue;
        }
        if dy <= prev.size.max(curr.size) * 1.4 && curr.span_width() < prev.span_width() * 0.65 {
            end += 1;
            continue;
        }
        break;
    }
    while end > start + 1 && rows[end - 1].segments.len() < 2 {
        let prev = &rows[end - 2];
        let last = &rows[end - 1];
        if prev.y - last.y <= prev.size.max(last.size) * 1.35
            && last.segments.len() == 1
            && fits_some_segment(&last.segments[0], &prev.segments)
        {
            break;
        }
        end -= 1;
    }
    end
}

fn try_borderless_run<'p>(
    page: &'p PageText,
    rows: &[Row<'p>],
    min_cols: usize,
    right_to_left: bool,
) -> Option<PageTable> {
    let multi_rows = rows.iter().filter(|row| row.segments.len() >= 2).count();
    if multi_rows < 3 || multi_rows * 10 < rows.len() * 8 {
        return None;
    }

    let (left, right, top_y, bottom_y) = rows_bounds(rows)?;
    // Skip regions overlapping dense vector graphics (charts, plots, diagrams).
    let overlapping_rules = page
        .rules
        .iter()
        .filter(|rule| {
            if rule.horizontal {
                rule.at >= bottom_y - 4.0
                    && rule.at <= top_y + 4.0
                    && rule.end >= left - 4.0
                    && rule.start <= right + 4.0
            } else {
                rule.at >= left - 4.0
                    && rule.at <= right + 4.0
                    && rule.end >= bottom_y - 4.0
                    && rule.start <= top_y + 4.0
            }
        })
        .count();
    if overlapping_rules >= 4 {
        return None;
    }

    let columns = detect_columns(rows, 8.0, 0.10)?;
    if columns.len() < min_cols {
        return None;
    }

    let mut cells = assign_rows_to_columns(rows, &columns, None);
    if cells.len() < 3 {
        return None;
    }
    let wide_rows =
        cells.iter().filter(|row| row.iter().filter(|cell| !cell.is_empty()).count() >= 3).count();
    if wide_rows * 2 < cells.len() {
        return None;
    }
    let mut col_counts = vec![0_usize; columns.len()];
    for row in &cells {
        for (col, cell) in row.iter().enumerate() {
            if !cell.is_empty() {
                col_counts[col] += 1;
            }
        }
    }
    if cells
        .iter()
        .any(|row| row.iter().enumerate().all(|(col, cell)| cell.is_empty() || col_counts[col] < 2))
    {
        return None;
    }
    let (grid, font_size, char_count) = build_grid_from_cells(page, &mut cells, right_to_left)?;
    // Reject side-by-side repeated figure axis labels / subplot captions
    // where most headers in the first row duplicate (`X | X | X` or `A | B | A | B`).
    if let Some(first_row) = grid.rows().next()
        && first_row.len() >= 3
    {
        let mut headers: Vec<&str> = first_row.iter().map(|cell| grid.text(cell)).collect();
        headers.sort_unstable();
        headers.dedup();
        if headers.len() * 2 <= first_row.len() {
            return None;
        }
    }
    Some(PageTable { grid, top_y, bottom_y, left, right, font_size, char_count })
}

fn fits_some_segment(seg: &Segment<'_>, prev: &[Segment<'_>]) -> bool {
    prev.iter().any(|other| seg.left >= other.left - 8.0 && seg.right <= other.right + 16.0)
}

/// Fast zero-allocation pre-scan: a borderless table with `min_cols` columns
/// requires at least one row with `>= min_cols - 1` horizontal gaps of at least
/// `10.5 pt` (the conservative lower bound on `seg_gap`).
fn has_candidate_row(
    glyphs: &[Positioned<'_>],
    range: std::ops::Range<usize>,
    used: &[bool],
    min_cols: usize,
) -> bool {
    let needed_gaps = min_cols.saturating_sub(1);
    let mut spans: Vec<(f64, f64)> = Vec::new();
    let mut i = range.start;
    while i < range.end {
        if used[i] {
            i += 1;
            continue;
        }
        let (_, base_y, first) = glyphs[i];
        spans.clear();
        let mut max_size = first.size;
        while i < range.end {
            let (x, y, g) = glyphs[i];
            if (base_y - y).abs() > 0.45 * max_size.max(g.size) {
                break;
            }
            if !used[i] {
                max_size = max_size.max(g.size);
                spans.push((x, x + g.width));
            }
            i += 1;
        }
        if spans.len() < min_cols {
            continue;
        }
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut gaps = 0_usize;
        let mut cur_right = spans[0].1;
        for &(left, right) in spans.iter().skip(1) {
            if left - cur_right >= 10.5 {
                gaps += 1;
                if gaps >= needed_gaps {
                    return true;
                }
            }
            cur_right = cur_right.max(right);
        }
    }
    false
}

fn rows_bounds(rows: &[Row<'_>]) -> Option<(f64, f64, f64, f64)> {
    let first = rows.first()?;
    let last = rows.last()?;
    let left =
        rows.iter().flat_map(|row| &row.segments).map(|seg| seg.left).fold(f64::MAX, f64::min);
    let right =
        rows.iter().flat_map(|row| &row.segments).map(|seg| seg.right).fold(f64::MIN, f64::max);
    let top_y = first.size.mul_add(0.8, first.y);
    let bottom_y = last.size.mul_add(-0.25, last.y);
    Some((left, right, top_y, bottom_y))
}
