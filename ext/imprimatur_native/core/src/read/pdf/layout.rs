//! From glyphs to blocks: lines by baseline, words by the gaps between
//! glyphs, paragraphs by the gaps between lines, headings by size, and
//! the running headers and footers left out.

mod bidi;
mod blocks;
mod columns;
mod tables;
#[cfg(test)]
mod tests;

use std::ops::Range;

use self::bidi::{Scratch, is_mark};
pub use self::blocks::pages;
pub use self::tables::PageTable;
use super::content::{Glyph, PageText};
use crate::read::span;
use crate::script::Counts;

/// Share of the page height, at the top and the bottom, where running
/// headers and footers live.
const EDGE: f64 = 0.09;
/// A gap wider than this share of the font size separates words.
const WORD_GAP: f64 = 0.18;
const POSITION_BUCKET: f64 = 3.0;

/// A line of a page, its text a span of the page's buffer.
#[derive(Debug, Clone)]
pub struct Line {
    pub span: Range<u32>,
    /// The baseline, in the frame where this line's text runs left to right.
    pub y: f64,
    /// Where the line starts and ends along its baseline, in that frame.
    pub left: f64,
    pub right: f64,
    pub size: f64,
    pub bold: bool,
    pub turns: u8,
    /// In the top or bottom margin of an upright page: a hash of the text,
    /// digits aside, to spot running headers and footers. 0 elsewhere.
    pub margin: u64,
    /// A hash of the text and its bucketed position and direction, to spot
    /// anything else that repeats at the same spot on most pages.
    pub repeat: u64,
}

/// A page's lines and their text (one buffer for all of them), its height
/// as shown, and how many images it draws.
#[derive(Debug, Default)]
pub struct PageLines {
    pub text: String,
    pub lines: Vec<Line>,
    pub tables: Vec<PageTable>,
    pub height: f64,
    pub images: u32,
}

impl PageLines {
    pub fn text(&self, line: &Line) -> &str {
        span::slice(&self.text, &line.span)
    }
}

/// A page's lines: upright text first, top to bottom, then each other
/// direction in turn.
pub fn lines(page: &PageText) -> PageLines {
    build_lines(page, false)
}

/// As [`lines`], for word boxes whose text is already in logical UTF-8 order
/// (such as OCR output), so RTL scripts keep their character order.
#[cfg(feature = "render")]
pub fn lines_logical(page: &PageText) -> PageLines {
    build_lines(page, true)
}

fn build_lines(page: &PageText, logical: bool) -> PageLines {
    let height = page.size.1.max(1.0);
    let out = PageLines {
        text: String::with_capacity(page.text.len() + page.text.len() / 8),
        lines: Vec::new(),
        tables: Vec::new(),
        height,
        images: u32::try_from(page.images).unwrap_or(u32::MAX),
    };
    let right_to_left = right_to_left(page);
    let mut emitter = LineEmitter {
        page,
        height,
        right_to_left,
        logical,
        pieces: Vec::new(),
        scratch: Scratch::default(),
        out,
    };
    let mut glyphs: Vec<(f64, f64, &Glyph)> = Vec::with_capacity(page.glyphs.len());
    for turns in 0..4_u8 {
        glyphs.clear();
        glyphs.extend(page.glyphs.iter().filter(|glyph| glyph.turns == turns).map(|glyph| {
            let (x, y) = match turns {
                1 => (glyph.y, -glyph.x),
                2 => (-glyph.x, -glyph.y),
                3 => (-glyph.y, glyph.x),
                _ => (glyph.x, glyph.y),
            };
            (x, y, glyph)
        }));
        glyphs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.total_cmp(&b.0)));
        if turns == 0 {
            emit_upright(page, &mut glyphs, height, right_to_left, &mut emitter);
        } else {
            emitter.emit(&mut glyphs, turns);
        }
    }
    emitter.out
}

pub(super) struct LineMetrics {
    pub right: f64,
    pub y: f64,
    pub size: f64,
    pub bold: bool,
}

/// Formats one sorted row of glyphs into `out`, applying word-gap spacing,
/// fake-bold deduplication, and UAX #9 `BiDi` reading order.
pub(super) fn format_line_text<'p>(
    page: &'p PageText,
    row: &[(f64, f64, &Glyph)],
    right_to_left: bool,
    pieces: &mut Vec<&'p str>,
    scratch: &mut Scratch,
    out: &mut String,
) -> LineMetrics {
    pieces.clear();
    let mut previous: Option<(f64, &Glyph, &str)> = None;
    let (mut size, mut bold, mut count) = (0.0_f64, 0_usize, 0_usize);
    let mut right = f64::MIN;
    for &(x, _, glyph) in row {
        let glyph_text = &page.text[glyph.text.start as usize..glyph.text.end as usize];
        if let Some((previous_x, last, last_text)) = previous {
            if last_text == glyph_text && (x - previous_x).abs() < 0.2 * glyph.size.max(1.0) {
                continue;
            }
            let gap = x - (previous_x + last.width);
            let blank = glyph_text.starts_with(' ')
                || last_text.ends_with(' ')
                || glyph_text.starts_with(is_mark);
            if !blank && gap > WORD_GAP * glyph.size.min(last.size).max(1.0) {
                pieces.push(" ");
            }
        }
        pieces.push(glyph_text);
        right = right.max(x + glyph.width);
        size = size.max(glyph.size);
        bold += usize::from(glyph.bold);
        count += 1;
        previous = Some((x, glyph, glyph_text));
    }
    bidi::reading_order(pieces, right_to_left, scratch);
    let start = out.len();
    for ch in pieces.iter().flat_map(|piece| piece.chars()) {
        if ch == ' ' && (out.len() == start || out.ends_with(' ')) {
            continue;
        }
        out.push(ch);
    }
    if out.ends_with(' ') {
        out.pop();
    }
    let y = row.first().map_or(0.0, |&(_, y, _)| y);
    LineMetrics { right, y, size, bold: bold * 2 > count }
}

fn emit_upright<'p>(
    page: &'p PageText,
    glyphs: &mut [(f64, f64, &'p Glyph)],
    height: f64,
    right_to_left: bool,
    emitter: &mut LineEmitter<'p>,
) {
    let mut used = vec![false; glyphs.len()];
    let mut page_tables = tables::extract_primary(page, glyphs, &mut used, right_to_left);
    if page_tables.is_empty() {
        if let Some(groups) = columns::split_groups(glyphs, page.size.0, height, right_to_left) {
            for mut group in groups {
                emitter.emit(&mut group, 0);
            }
        } else {
            emitter.emit(glyphs, 0);
        }
        return;
    }
    let remaining: Vec<(f64, f64, &'p Glyph)> =
        glyphs.iter().enumerate().filter_map(|(idx, &item)| (!used[idx]).then_some(item)).collect();

    // Split remaining upright text into vertical bands around extracted tables
    // so two-column prose above and below a spanning table stays in order.
    let mut cuts: Vec<f64> =
        page_tables.iter().map(|t| f64::midpoint(t.top_y, t.bottom_y)).collect();
    cuts.sort_by(|a, b| b.total_cmp(a));
    let mut band_top = f64::INFINITY;
    for cut in cuts.into_iter().chain(std::iter::once(f64::NEG_INFINITY)) {
        let mut band: Vec<(f64, f64, &'p Glyph)> =
            remaining.iter().copied().filter(|&(_, y, _)| y <= band_top && y > cut).collect();
        if !band.is_empty() {
            if let Some(groups) = columns::split_groups(&band, page.size.0, height, right_to_left) {
                for mut group in groups {
                    emitter.emit(&mut group, 0);
                }
            } else {
                emitter.emit(&mut band, 0);
            }
        }
        band_top = cut;
    }
    page_tables.sort_by(|a, b| b.top_y.total_cmp(&a.top_y));
    emitter.out.tables = page_tables;
}

struct LineEmitter<'p> {
    page: &'p PageText,
    height: f64,
    right_to_left: bool,
    logical: bool,
    pieces: Vec<&'p str>,
    scratch: Scratch,
    out: PageLines,
}

impl<'p> LineEmitter<'p> {
    fn emit(&mut self, glyphs: &mut [(f64, f64, &'p Glyph)], turns: u8) {
        let mut start = 0;
        while start < glyphs.len() {
            let mut end = row_end(glyphs, start);
            if !self.logical
                && let Some(merged) = attach_superscript(glyphs, start, end)
            {
                end = merged;
            }
            let row = &mut glyphs[start..end];
            row.sort_by(|a, b| a.0.total_cmp(&b.0));
            let added = self.out.lines.len();
            if self.logical {
                #[cfg(feature = "render")]
                line_logical(self.page, row, turns, self.right_to_left, &mut self.out);
            } else {
                line(
                    self.page,
                    row,
                    turns,
                    self.right_to_left,
                    &mut self.pieces,
                    &mut self.scratch,
                    &mut self.out,
                );
            }
            if let Some(line) = self.out.lines.get_mut(added)
                && turns == 0
                && (line.y > self.height * (1.0 - EDGE) || line.y < self.height * EDGE)
            {
                let text = span::slice(&self.out.text, &line.span);
                line.margin = margin_key(text);
            }
            start = end;
        }
    }
}

fn row_end(glyphs: &[(f64, f64, &Glyph)], start: usize) -> usize {
    let (_, baseline, first) = glyphs[start];
    let mut end = start + 1;
    while end < glyphs.len() {
        let (_, y, glyph) = glyphs[end];
        if (baseline - y).abs() > 0.45 * first.size.max(glyph.size) {
            break;
        }
        end += 1;
    }
    end
}

const SUPERSCRIPT_GLYPHS: usize = 3;
const SUPERSCRIPT_SIZE_RATIO: f64 = 0.85;

fn attach_superscript(glyphs: &[(f64, f64, &Glyph)], start: usize, end: usize) -> Option<usize> {
    if end - start > SUPERSCRIPT_GLYPHS || end >= glyphs.len() {
        return None;
    }
    let row = &glyphs[start..end];
    let (_, baseline, _) = glyphs[start];
    let (next_x, next_y, next) = glyphs[end];
    let base_size = next.size;
    let candidate_size = row.iter().map(|&(_, _, glyph)| glyph.size).fold(0.0, f64::max);
    let raised = baseline - next_y;
    if raised <= 0.0 || raised > base_size.max(candidate_size) {
        return None;
    }
    if row.iter().any(|&(_, _, glyph)| glyph.size > SUPERSCRIPT_SIZE_RATIO * base_size) {
        return None;
    }
    let row_left = row.iter().map(|&(x, _, _)| x).fold(f64::MAX, f64::min);
    let row_right = row.iter().map(|&(x, _, glyph)| x + glyph.width).fold(f64::MIN, f64::max);
    let next_right = next_x + next.width;
    let gap = if row_left >= next_right {
        row_left - next_right
    } else if next_x >= row_right {
        next_x - row_right
    } else {
        return None;
    };
    if gap > WORD_GAP * base_size.max(1.0) {
        return None;
    }
    Some(row_end(glyphs, end))
}

/// Whether a page reads right to left: more of its letters, those in the
/// top and bottom margins of upright text aside, are right to left.
fn right_to_left(page: &PageText) -> bool {
    let height = page.size.1.max(1.0);
    let mut counts = Counts::default();
    for glyph in &page.glyphs {
        if glyph.turns == 0 && (glyph.y > height * (1.0 - EDGE) || glyph.y < height * EDGE) {
            continue;
        }
        counts.add(&page.text[glyph.text.start as usize..glyph.text.end as usize]);
    }
    counts.right_to_left()
}

/// One line's text, appended to `out.text`: spaces where glyphs leave a
/// word gap, a glyph drawn twice on itself (fake bold) kept once, and
/// right-to-left text in reading order, in the page's direction. A line
/// with no text is not added.
fn line<'p>(
    page: &'p PageText,
    row: &[(f64, f64, &Glyph)],
    turns: u8,
    right_to_left: bool,
    pieces: &mut Vec<&'p str>,
    scratch: &mut Scratch,
    out: &mut PageLines,
) {
    let start = out.text.len();
    let metrics = format_line_text(page, row, right_to_left, pieces, scratch, &mut out.text);
    if out.text.len() == start {
        return;
    }
    let (left, y, _) = row[0];
    let span = span::end(&out.text[..start])..span::end(&out.text);
    let text = span::slice(&out.text, &span);
    let repeat = repeat_key(text, left, y, turns);
    out.lines.push(Line {
        span,
        y,
        left,
        right: metrics.right,
        size: metrics.size,
        bold: metrics.bold,
        turns,
        margin: 0,
        repeat,
    });
}

/// One line of already-logical word boxes (OCR): orders words right-to-left on
/// RTL lines without reversing letters inside each word.
#[cfg(feature = "render")]
fn line_logical(
    page: &PageText,
    row: &mut [(f64, f64, &Glyph)],
    turns: u8,
    right_to_left: bool,
    out: &mut PageLines,
) {
    let mut counts = Counts::default();
    let (mut left, mut right, mut size) = (f64::MAX, f64::MIN, 0.0_f64);
    for &(x, _, glyph) in row.iter() {
        counts.add(&page.text[glyph.text.start as usize..glyph.text.end as usize]);
        left = left.min(x);
        right = right.max(x + glyph.width);
        size = size.max(glyph.size);
    }
    if bidi::line_right_to_left(counts, right_to_left) {
        row.sort_by(|a, b| b.0.total_cmp(&a.0));
    }
    let start = out.text.len();
    for &(_, _, glyph) in row.iter() {
        let word = &page.text[glyph.text.start as usize..glyph.text.end as usize];
        if word.is_empty() {
            continue;
        }
        if out.text.len() > start {
            out.text.push(' ');
        }
        out.text.push_str(word);
    }
    if out.text.len() == start {
        return;
    }
    let y = row[0].1;
    let span = span::end(&out.text[..start])..span::end(&out.text);
    let text = span::slice(&out.text, &span);
    let repeat = repeat_key(text, left, y, turns);
    out.lines.push(Line { span, y, left, right, size, bold: false, turns, margin: 0, repeat });
}

/// A hash of a line's text with digits as `#` and ASCII letters lowercased
/// (FNV-1a), never 0: page 3 of 9 and page 4 of 9 are one running line.
fn margin_key(text: &str) -> u64 {
    let hash = text.chars().fold(0xcbf2_9ce4_8422_2325_u64, |hash, ch| {
        let ch = if ch.is_ascii_digit() { '#' } else { ch.to_ascii_lowercase() };
        (hash ^ u64::from(u32::from(ch))).wrapping_mul(0x0100_0000_01b3)
    });
    hash.max(1)
}

#[expect(clippy::cast_possible_truncation, reason = "page coordinates fit in i64")]
fn repeat_key(text: &str, left: f64, y: f64, turns: u8) -> u64 {
    let bucket = |value: f64| (value / POSITION_BUCKET).round() as i64;
    let mut hash = margin_key(text);
    for part in [u64::from(turns), bucket(left).cast_unsigned(), bucket(y).cast_unsigned()] {
        hash = (hash ^ part).wrapping_mul(0x0100_0000_01b3);
    }
    hash.max(1)
}
