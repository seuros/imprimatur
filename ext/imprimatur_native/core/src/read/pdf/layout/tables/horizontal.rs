//! Horizontal-rule (`booktabs`) table detection: finds tables framed by
//! spanning horizontal dividers without vertical grid lines (LaTeX booktabs,
//! financial statements, modern invoices).

use super::super::super::content::{PageText, Rule};
use super::projection::{assign_rows_to_columns, build_rows, detect_columns};
use super::{PageTable, Positioned, build_grid_from_cells, y_band_range};

const MIN_BOOKTABS_RULE_LEN: f64 = 60.0;
const RULE_OVERLAP_RATIO: f64 = 0.60;
const BOOKTABS_PAD_X: f64 = 8.0;
const BOOKTABS_PAD_Y: f64 = 3.0;

/// Extracts tables framed by spanning horizontal rules without vertical borders.
pub(super) fn extract_horizontal_rule_tables<'p>(
    page: &'p PageText,
    glyphs: &[Positioned<'p>],
    used: &mut [bool],
    horiz_all: &[Rule],
    right_to_left: bool,
) -> Vec<PageTable> {
    if horiz_all.len() < 2 || glyphs.is_empty() {
        return Vec::new();
    }
    let mut horiz: Vec<Rule> = horiz_all
        .iter()
        .copied()
        .filter(|rule| rule.end - rule.start >= MIN_BOOKTABS_RULE_LEN)
        .collect();
    if horiz.len() < 2 {
        return Vec::new();
    }
    horiz.reverse();

    let groups = group_aligned_horizontals(&horiz, page, glyphs, used);
    let mut tables = Vec::new();
    for group in groups {
        if group.len() < 2 {
            continue;
        }
        let top_y = group[0].at;
        let bottom_y = group[group.len() - 1].at;
        if top_y - bottom_y < 14.0 {
            continue;
        }
        let left = group.iter().map(|rule| rule.start).fold(f64::MAX, f64::min);
        let right = group.iter().map(|rule| rule.end).fold(f64::MIN, f64::max);
        let row_rules: Vec<f64> = group.iter().map(|rule| rule.at).collect();
        if let Some(table) = extract_ruled_zone(
            page,
            glyphs,
            used,
            (left, right, top_y, bottom_y),
            &row_rules,
            right_to_left,
        ) {
            tables.push(table);
        }
    }
    tables
}

fn horizontal_overlap_ratio(a: Rule, b: Rule) -> f64 {
    let overlap = (a.end.min(b.end) - a.start.max(b.start)).max(0.0);
    let max_len = (a.end - a.start).max(b.end - b.start).max(1.0);
    overlap / max_len
}

/// Groups horizontally aligned spanning rules into separate tables, breaking a
/// group whenever full-width prose lines sit between two rules.
fn group_aligned_horizontals(
    horiz: &[Rule],
    page: &PageText,
    glyphs: &[Positioned<'_>],
    used: &[bool],
) -> Vec<Vec<Rule>> {
    let mut visited = vec![false; horiz.len()];
    let mut groups = Vec::new();
    for i in 0..horiz.len() {
        if visited[i] {
            continue;
        }
        visited[i] = true;
        let mut group = vec![horiz[i]];
        for j in (i + 1)..horiz.len() {
            if visited[j] {
                continue;
            }
            let last = group[group.len() - 1];
            let cand = horiz[j];
            if horizontal_overlap_ratio(last, cand) < RULE_OVERLAP_RATIO {
                continue;
            }
            if has_prose_gap(page, glyphs, used, last, cand) {
                break;
            }
            visited[j] = true;
            group.push(cand);
        }
        if group.len() >= 2 {
            groups.push(group);
        }
    }
    groups
}

/// Returns true if the vertical band between `upper` and `lower` contains
/// multiple full-width single-segment prose lines (e.g., a caption or section
/// between two stacked tables on the same page).
fn has_prose_gap(
    page: &PageText,
    glyphs: &[Positioned<'_>],
    used: &[bool],
    upper: Rule,
    lower: Rule,
) -> bool {
    if upper.at - lower.at < 14.0 {
        return false;
    }
    let left = upper.start.min(lower.start) - BOOKTABS_PAD_X;
    let right = upper.end.max(lower.end) + BOOKTABS_PAD_X;
    let width = (right - left).max(1.0);
    let range = y_band_range(glyphs, upper.at, lower.at, 24.0);
    let pool: Vec<(usize, Positioned<'_>)> = range
        .filter_map(|idx| {
            let item @ (x, y, glyph) = glyphs[idx];
            let cy = glyph.size.mul_add(0.3, y);
            (!used[idx] && x >= left && x <= right && cy < upper.at - 1.0 && cy > lower.at + 1.0)
                .then_some((idx, item))
        })
        .collect();
    if pool.len() < 12 {
        return false;
    }
    let rows = build_rows(&pool, page, 1.25, 7.0);
    let mut consecutive_prose = 0_usize;
    for row in &rows {
        if row.segments.len() == 1 && row.segments[0].words >= 6 && row.span_width() >= width * 0.55
        {
            consecutive_prose += 1;
            if consecutive_prose >= 2 {
                return true;
            }
        } else {
            consecutive_prose = 0;
        }
    }
    false
}

fn extract_ruled_zone<'p>(
    page: &'p PageText,
    glyphs: &[Positioned<'p>],
    used: &mut [bool],
    (left, right, top_y, bottom_y): (f64, f64, f64, f64),
    row_rules: &[f64],
    right_to_left: bool,
) -> Option<PageTable> {
    let range = y_band_range(glyphs, top_y, bottom_y, 32.0);
    let pool: Vec<(usize, Positioned<'_>)> = range
        .filter_map(|idx| {
            let item @ (x, y, glyph) = glyphs[idx];
            let cy = glyph.size.mul_add(0.3, y);
            (!used[idx]
                && x >= left - BOOKTABS_PAD_X
                && x + glyph.width <= right + BOOKTABS_PAD_X
                && cy <= top_y + BOOKTABS_PAD_Y
                && cy >= bottom_y - BOOKTABS_PAD_Y)
                .then_some((idx, item))
        })
        .collect();
    if pool.len() < 4 {
        return None;
    }

    let rows = build_rows(&pool, page, 0.72, 4.2);
    if rows.len() < 2 || rows.iter().any(|row| row.is_dot_leader) {
        return None;
    }
    let multi_rows = rows.iter().filter(|row| row.segments.len() >= 2).count();
    if multi_rows < 2 || multi_rows * 10 < rows.len() * 6 {
        return None;
    }

    let columns = detect_columns(&rows, 3.8, 0.20)?;
    if columns.len() < 2 {
        return None;
    }

    // Reject algorithm/pseudocode boxes framed by horizontal rules: in a real
    // table, most rows do not have continuous prose running straight across the
    // discovered column boundaries without a word gap.
    let crossing_rows = rows.iter().filter(|row| row.crosses_columns_without_gap(&columns)).count();
    if crossing_rows * 3 > rows.len() {
        return None;
    }

    let mut cells = assign_rows_to_columns(&rows, &columns, Some(row_rules));
    let populated_multi =
        cells.iter().filter(|row| row.iter().filter(|cell| !cell.is_empty()).count() >= 2).count();
    if populated_multi < 2 || (cells.len() >= 6 && populated_multi * 10 < cells.len() * 6) {
        return None;
    }
    let (grid, font_size, char_count) = build_grid_from_cells(page, &mut cells, right_to_left)?;
    for row in &rows {
        for &idx in &row.glyph_indices {
            used[idx] = true;
        }
    }
    Some(PageTable { grid, top_y, bottom_y, left, right, font_size, char_count })
}
