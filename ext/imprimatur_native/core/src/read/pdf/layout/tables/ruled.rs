//! Tier 1 PDF table recovery: ruled grids reconstructed from axis-aligned
//! horizontal and vertical vector borders (`re` strokes, `m`/`l` strokes, and
//! thin filled dividers).

use super::super::super::content::{PageText, Rule};
use super::super::row_end;
use super::{PageTable, Positioned, build_grid_from_cells, y_band_range};

const MERGE_AT_TOL: f64 = 1.5;
const MERGE_GAP_TOL: f64 = 2.0;
const MIN_MERGED_LEN: f64 = 8.0;
const INTERSECT_TOL: f64 = 2.5;
const AXIS_CLUSTER_TOL: f64 = 3.0;
const OPEN_SIDE_MIN: f64 = 8.0;
const BBOX_PAD: f64 = 2.0;

/// Extracts every ruled grid table (`>= 2` rows x `>= 2` columns) from the
/// page's upright glyphs, marking consumed glyph indices in `used`.
pub(super) fn extract_ruled<'p>(
    page: &'p PageText,
    glyphs: &[Positioned<'p>],
    used: &mut [bool],
    horiz: &[Rule],
    vert: &[Rule],
    right_to_left: bool,
) -> Vec<PageTable> {
    if horiz.len() < 2 || vert.is_empty() || glyphs.is_empty() {
        return Vec::new();
    }

    let components = connected_components(horiz, vert);
    let mut tables = Vec::new();
    for (h_indices, v_indices) in components {
        if h_indices.len() < 2 || v_indices.is_empty() {
            continue;
        }
        let comp_h: Vec<Rule> = h_indices.iter().map(|&idx| horiz[idx]).collect();
        let comp_v: Vec<Rule> = v_indices.iter().map(|&idx| vert[idx]).collect();
        if let Some(table) = extract_component(page, glyphs, used, &comp_h, &comp_v, right_to_left)
        {
            tables.push(table);
        }
    }
    tables
}

/// Splits `rules` into merged collinear horizontal and vertical segments.
pub(super) fn split_and_merge(rules: &[Rule]) -> (Vec<Rule>, Vec<Rule>) {
    let (horiz, vert): (Vec<_>, Vec<_>) = rules.iter().copied().partition(|rule| rule.horizontal);
    (merge_collinear(horiz), merge_collinear(vert))
}

fn merge_collinear(mut rules: Vec<Rule>) -> Vec<Rule> {
    if rules.is_empty() {
        return rules;
    }
    rules.sort_by(|a, b| a.at.total_cmp(&b.at).then(a.start.total_cmp(&b.start)));
    let mut merged: Vec<Rule> = Vec::with_capacity(rules.len());
    let mut start = 0;
    while start < rules.len() {
        let base_at = rules[start].at;
        let mut end = start + 1;
        while end < rules.len() && (rules[end].at - base_at).abs() <= MERGE_AT_TOL {
            end += 1;
        }
        let group = &mut rules[start..end];
        group.sort_by(|a, b| a.start.total_cmp(&b.start));
        let mut current = group[0];
        let mut weight = (current.end - current.start).max(1.0);
        let mut weighted_at = current.at * weight;
        for &next in group.iter().skip(1) {
            if next.start <= current.end + MERGE_GAP_TOL {
                let next_w = (next.end - next.start).max(1.0);
                current.end = current.end.max(next.end);
                weighted_at = next.at.mul_add(next_w, weighted_at);
                weight += next_w;
                current.at = weighted_at / weight;
            } else {
                if current.end - current.start >= MIN_MERGED_LEN {
                    merged.push(current);
                }
                current = next;
                weight = (current.end - current.start).max(1.0);
                weighted_at = current.at * weight;
            }
        }
        if current.end - current.start >= MIN_MERGED_LEN {
            merged.push(current);
        }
        start = end;
    }
    merged.sort_by(|a, b| a.at.total_cmp(&b.at));
    merged
}

fn visit_crossing(rule: Rule, others: &[Rule], seen: &mut [bool], queue: &mut Vec<usize>) {
    let lo = others.partition_point(|other| other.at < rule.start - INTERSECT_TOL);
    for (offset, &other) in others[lo..].iter().enumerate() {
        if other.at > rule.end + INTERSECT_TOL {
            break;
        }
        let idx = lo + offset;
        if !seen[idx]
            && rule.at >= other.start - INTERSECT_TOL
            && rule.at <= other.end + INTERSECT_TOL
        {
            seen[idx] = true;
            queue.push(idx);
        }
    }
}

fn connected_components(horiz: &[Rule], vert: &[Rule]) -> Vec<(Vec<usize>, Vec<usize>)> {
    let mut seen_h = vec![false; horiz.len()];
    let mut seen_v = vec![false; vert.len()];
    let mut components = Vec::new();
    let mut queue_h = Vec::new();
    let mut queue_v = Vec::new();

    for start_h in 0..horiz.len() {
        if seen_h[start_h] {
            continue;
        }
        seen_h[start_h] = true;
        queue_h.clear();
        queue_v.clear();
        queue_h.push(start_h);
        let mut comp_h = Vec::new();
        let mut comp_v = Vec::new();

        while !queue_h.is_empty() || !queue_v.is_empty() {
            while let Some(hi) = queue_h.pop() {
                comp_h.push(hi);
                visit_crossing(horiz[hi], vert, &mut seen_v, &mut queue_v);
            }
            while let Some(vi) = queue_v.pop() {
                comp_v.push(vi);
                visit_crossing(vert[vi], horiz, &mut seen_h, &mut queue_h);
            }
        }
        if !comp_v.is_empty() {
            components.push((comp_h, comp_v));
        }
    }
    components
}

fn cluster_coords(mut values: Vec<f64>, descending: bool) -> Vec<f64> {
    if values.is_empty() {
        return values;
    }
    values.sort_by(f64::total_cmp);
    let mut out = Vec::new();
    let mut sum = values[0];
    let mut count = 1_usize;
    let mut anchor = values[0];
    for &value in values.iter().skip(1) {
        if (value - anchor).abs() <= AXIS_CLUSTER_TOL {
            sum += value;
            count += 1;
        } else {
            #[expect(clippy::cast_precision_loss, reason = "small cluster count")]
            out.push(sum / count as f64);
            anchor = value;
            sum = value;
            count = 1;
        }
    }
    #[expect(clippy::cast_precision_loss, reason = "small cluster count")]
    out.push(sum / count as f64);
    if descending {
        out.reverse();
    }
    out
}

fn extract_component<'p>(
    page: &'p PageText,
    glyphs: &[Positioned<'p>],
    used: &mut [bool],
    comp_h: &[Rule],
    comp_v: &[Rule],
    right_to_left: bool,
) -> Option<PageTable> {
    let mut xs = cluster_coords(comp_v.iter().map(|rule| rule.at).collect(), false);
    let mut ys = cluster_coords(comp_h.iter().map(|rule| rule.at).collect(), true);
    let span = |rules: &[Rule]| {
        rules.iter().fold((f64::MAX, f64::MIN), |(lo, hi), r| (lo.min(r.start), hi.max(r.end)))
    };
    let (h_min, h_max) = span(comp_h);
    let (v_min, v_max) = span(comp_v);
    if xs.first().is_some_and(|&x| h_min < x - OPEN_SIDE_MIN) {
        xs.insert(0, h_min);
    }
    if xs.last().is_some_and(|&x| h_max > x + OPEN_SIDE_MIN) {
        xs.push(h_max);
    }
    if ys.first().is_some_and(|&y| v_max > y + OPEN_SIDE_MIN) {
        ys.insert(0, v_max);
    }
    if ys.last().is_some_and(|&y| v_min < y - OPEN_SIDE_MIN) {
        ys.push(v_min);
    }
    if xs.len() < 3 || xs.len() > 32 || ys.len() < 2 {
        return None;
    }

    let (&left, &right) = (xs.first()?, xs.last()?);
    let (&top_y, &bottom_y) = (ys.first()?, ys.last()?);
    if right - left < 20.0 || top_y - bottom_y < 14.0 {
        return None;
    }

    let range = y_band_range(glyphs, top_y, bottom_y, 32.0);
    let inside_indices: Vec<usize> = range
        .filter(|&idx| {
            let (x, y, glyph) = glyphs[idx];
            let cx = glyph.width.mul_add(0.5, x);
            let cy = glyph.size.mul_add(0.3, y);
            !used[idx]
                && cx >= left - BBOX_PAD
                && cx <= right + BBOX_PAD
                && cy >= bottom_y - BBOX_PAD
                && cy <= top_y + BBOX_PAD
        })
        .collect();
    if inside_indices.len() < 3 {
        return None;
    }

    let row_bands = build_row_bands(&ys, glyphs, &inside_indices, &xs);
    if row_bands.len() < 2 {
        return None;
    }

    let num_cols = xs.len() - 1;
    let mut cells: Vec<Vec<Vec<Positioned<'_>>>> =
        vec![vec![Vec::new(); num_cols]; row_bands.len()];

    for &idx in &inside_indices {
        let item @ (x, y, glyph) = glyphs[idx];
        let cx = glyph.width.mul_add(0.5, x);
        let cy = glyph.size.mul_add(0.3, y);
        let Some(row_idx) =
            row_bands.iter().position(|&(hi, lo)| cy <= hi + BBOX_PAD && cy >= lo - BBOX_PAD)
        else {
            continue;
        };
        let col_idx = find_column(&xs, cx);
        cells[row_idx][col_idx].push(item);
    }

    // Reject vector plots/charts whose vertical gridlines slice right through the middle of words.
    if has_mid_word_rule_splits(&cells, &row_bands, &xs, comp_v) {
        return None;
    }

    merge_unruled_colspans(&mut cells, &row_bands, &xs, comp_v);

    let (grid, font_size, char_count) = build_grid_from_cells(page, &mut cells, right_to_left)?;
    for idx in inside_indices {
        used[idx] = true;
    }
    Some(PageTable { grid, top_y, bottom_y, left, right, font_size, char_count })
}

fn has_divider_at(comp_v: &[Rule], boundary_x: f64, mid_y: f64) -> bool {
    comp_v.iter().any(|v| {
        (v.at - boundary_x).abs() <= AXIS_CLUSTER_TOL
            && v.start <= mid_y + 2.0
            && v.end >= mid_y - 2.0
    })
}

/// Returns true when vertical dividers in `comp_v` slice mid-word through
/// text on the same baseline (characteristic of bar charts, plots, and
/// overlaid diagram gridlines rather than real table cell borders).
fn has_mid_word_rule_splits(
    cells: &[Vec<Vec<Positioned<'_>>>],
    row_bands: &[(f64, f64)],
    xs: &[f64],
    comp_v: &[Rule],
) -> bool {
    let num_cols = xs.len().saturating_sub(1);
    let (mut sliced, mut checked) = (0_usize, 0_usize);
    for (row_idx, &(hi, lo)) in row_bands.iter().enumerate() {
        let mid_y = f64::midpoint(hi, lo);
        for col in 1..num_cols {
            let boundary_x = xs[col];
            if !has_divider_at(comp_v, boundary_x, mid_y)
                || cells[row_idx][col - 1].is_empty()
                || cells[row_idx][col].is_empty()
            {
                continue;
            }
            for &(lx, ly, lg) in &cells[row_idx][col - 1] {
                let lr = lx + lg.width;
                if (boundary_x - lr).abs() > lg.size.max(6.0) * 0.8 {
                    continue;
                }
                if let Some(&(rx, _, rg)) = cells[row_idx][col]
                    .iter()
                    .find(|&&(_, ry, rg)| (ly - ry).abs() <= 0.45 * lg.size.max(rg.size))
                {
                    checked += 1;
                    if rx - lr <= 0.25 * lg.size.min(rg.size).max(1.0) {
                        sliced += 1;
                    }
                }
            }
        }
    }
    sliced >= 2 || (checked > 0 && sliced * 3 >= checked)
}

fn find_column(xs: &[f64], cx: f64) -> usize {
    for col in 0..xs.len().saturating_sub(1) {
        if cx < xs[col + 1] {
            return col;
        }
    }
    xs.len().saturating_sub(2)
}

/// Builds `(top_y, bottom_y)` row bands from horizontal rules; when a table
/// draws only outer/header horizontal rules (`ys.len() <= 3`) with vertical
/// column dividers, splits tall un-ruled body bands by aligned text baselines.
fn build_row_bands(
    ys: &[f64],
    glyphs: &[Positioned<'_>],
    inside: &[usize],
    xs: &[f64],
) -> Vec<(f64, f64)> {
    let mut bands = Vec::new();
    let allow_subsplit = ys.len() <= 3;
    for pair in ys.windows(2) {
        let (hi, lo) = (pair[0], pair[1]);
        if hi - lo < 4.0 {
            continue;
        }
        if allow_subsplit && let Some(sub) = split_unruled_band(hi, lo, glyphs, inside, xs) {
            bands.extend(sub);
        } else {
            bands.push((hi, lo));
        }
    }
    bands
}

fn split_unruled_band(
    hi: f64,
    lo: f64,
    glyphs: &[Positioned<'_>],
    inside: &[usize],
    xs: &[f64],
) -> Option<Vec<(f64, f64)>> {
    let mut band_glyphs: Vec<Positioned<'_>> = inside
        .iter()
        .map(|&idx| glyphs[idx])
        .filter(|&(_, y, g)| {
            let cy = g.size.mul_add(0.3, y);
            cy <= hi + BBOX_PAD && cy >= lo - BBOX_PAD
        })
        .collect();
    if band_glyphs.len() < 4 {
        return None;
    }
    band_glyphs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.total_cmp(&b.0)));

    let mut row_ys = Vec::new();
    let mut multi_col_rows = 0_usize;
    let mut start = 0;
    while start < band_glyphs.len() {
        let end = row_end(&band_glyphs, start);
        let slice = &band_glyphs[start..end];
        let mut cols_hit = 0_u64;
        for &(x, _, g) in slice {
            let col = find_column(xs, g.width.mul_add(0.5, x));
            if col < 64 {
                cols_hit |= 1_u64 << col;
            }
        }
        if cols_hit.count_ones() >= 2 {
            multi_col_rows += 1;
        }
        let mid_y = slice.iter().map(|&(_, y, g)| g.size.mul_add(0.3, y)).sum::<f64>()
            / f64::from(u32::try_from(slice.len()).unwrap_or(1));
        row_ys.push(mid_y);
        start = end;
    }
    if row_ys.len() < 2 || multi_col_rows < 2 {
        return None;
    }
    let mut out = Vec::with_capacity(row_ys.len());
    for i in 0..row_ys.len() {
        let top = if i == 0 { hi } else { f64::midpoint(row_ys[i - 1], row_ys[i]) };
        let bot = if i + 1 == row_ys.len() { lo } else { f64::midpoint(row_ys[i], row_ys[i + 1]) };
        out.push((top, bot));
    }
    Some(out)
}

/// If a row has glyphs crossing an interior column boundary where no vertical
/// rule actually spans that row (a merged header/colspan cell), keep the
/// unbroken word cluster in its left column instead of splitting it mid-word.
fn merge_unruled_colspans(
    cells: &mut [Vec<Vec<Positioned<'_>>>],
    row_bands: &[(f64, f64)],
    xs: &[f64],
    comp_v: &[Rule],
) {
    let num_cols = xs.len().saturating_sub(1);
    for (row_idx, &(hi, lo)) in row_bands.iter().enumerate() {
        let mid_y = f64::midpoint(hi, lo);
        for col in (1..num_cols).rev() {
            if has_divider_at(comp_v, xs[col], mid_y)
                || cells[row_idx][col - 1].is_empty()
                || cells[row_idx][col].is_empty()
            {
                continue;
            }
            let left_max = cells[row_idx][col - 1]
                .iter()
                .map(|&(x, _, g)| x + g.width)
                .fold(f64::MIN, f64::max);
            let right_min = cells[row_idx][col].iter().map(|&(x, _, _)| x).fold(f64::MAX, f64::min);
            let max_size =
                cells[row_idx][col].iter().map(|&(_, _, g)| g.size).fold(1.0_f64, f64::max);
            if right_min - left_max <= max_size * 1.1 {
                let moved = std::mem::take(&mut cells[row_idx][col]);
                cells[row_idx][col - 1].extend(moved);
            }
        }
    }
}
