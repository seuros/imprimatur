//! Axis-aligned vector rules (table borders and horizontal dividers) collected
//! from a page's content stream in the displayed page frame.

use super::geometry::{Matrix, multiply};
use super::operands::Operand;

/// Maximum vector rules retained per page so dense vector graphics stay bounded.
const MAX_RULES: usize = 16_384;
/// Maximum pending path primitives before dropping further path entries.
const MAX_PENDING: usize = 4_096;
/// Maximum thickness (in points) for a filled rectangle/polygon to count as a rule.
const MAX_RULE_THICKNESS: f64 = 3.5;
/// Minimum length (in points) for a stroked segment to count as a rule.
const MIN_STROKE_LEN: f64 = 4.0;
/// Minimum length (in points) for a thin filled bar to count as a rule.
const MIN_FILL_LEN: f64 = 8.0;
/// Axis-alignment tolerance in points.
const AXIS_TOL: f64 = 0.5;

/// An axis-aligned line segment in the displayed page frame (rotation applied,
/// `y` upward from the bottom-left corner).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rule {
    pub horizontal: bool,
    /// `y` coordinate when horizontal; `x` coordinate when vertical.
    pub at: f64,
    /// Minimum `x` when horizontal; minimum `y` when vertical.
    pub start: f64,
    /// Maximum `x` when horizontal; maximum `y` when vertical.
    pub end: f64,
}

type Point = (f64, f64);
type Segment = (Point, Point);

/// Pending PDF path built by `m`, `l`, `h`, `re` and committed on `S`/`f`/`B`
/// (or discarded on `n`).
#[derive(Default)]
pub(super) struct Path {
    rotation: Matrix,
    page_size: (f64, f64),
    subpath_start: Option<Point>,
    current: Option<Point>,
    segments: Vec<Segment>,
    rects: Vec<[f64; 4]>,
}

impl Path {
    pub(super) const fn new(rotation: Matrix, page_size: (f64, f64)) -> Self {
        Self {
            rotation,
            page_size,
            subpath_start: None,
            current: None,
            segments: Vec::new(),
            rects: Vec::new(),
        }
    }

    #[inline]
    pub(super) fn operator(
        &mut self,
        op: &[u8],
        operands: &[Operand<'_>],
        ctm: &Matrix,
        out: &mut Vec<Rule>,
    ) {
        let number = |index: usize| match operands.get(index) {
            Some(&Operand::Number(value)) => value,
            _ => 0.0,
        };
        match op {
            b"m" if operands.len() >= 2 => self.move_to(number(0), number(1)),
            b"l" if operands.len() >= 2 => self.line_to(number(0), number(1)),
            b"c" if operands.len() >= 6 => self.curve_to(number(4), number(5)),
            b"v" | b"y" if operands.len() >= 4 => self.curve_to(number(2), number(3)),
            b"h" => self.close(),
            b"re" if operands.len() >= 4 => {
                self.rect(number(0), number(1), number(2), number(3));
            }
            b"S" | b"s" => {
                if op == b"s" {
                    self.close();
                }
                self.commit(ctm, true, false, out);
            }
            b"f" | b"F" | b"f*" => self.commit(ctm, false, true, out),
            b"B" | b"B*" | b"b" | b"b*" => {
                if op == b"b" || op == b"b*" {
                    self.close();
                }
                self.commit(ctm, true, true, out);
            }
            b"n" => self.clear(),
            _ => {}
        }
    }

    const fn move_to(&mut self, x: f64, y: f64) {
        self.subpath_start = Some((x, y));
        self.current = Some((x, y));
    }

    fn line_to(&mut self, x: f64, y: f64) {
        if let Some(from) = self.current
            && self.segments.len() < MAX_PENDING
        {
            self.segments.push((from, (x, y)));
        }
        self.current = Some((x, y));
    }

    const fn curve_to(&mut self, x: f64, y: f64) {
        self.current = Some((x, y));
    }

    fn close(&mut self) {
        if let (Some(from), Some(start)) = (self.current, self.subpath_start) {
            if self.segments.len() < MAX_PENDING {
                self.segments.push((from, start));
            }
            self.current = Some(start);
        }
    }

    fn rect(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if self.rects.len() < MAX_PENDING {
            self.rects.push([x, y, w, h]);
        }
        self.subpath_start = Some((x, y));
        self.current = Some((x, y));
    }

    fn clear(&mut self) {
        self.subpath_start = None;
        self.current = None;
        self.segments.clear();
        self.rects.clear();
    }

    fn commit(&mut self, ctm: &Matrix, stroked: bool, filled: bool, out: &mut Vec<Rule>) {
        if (self.segments.is_empty() && self.rects.is_empty()) || out.len() >= MAX_RULES {
            self.clear();
            return;
        }
        let shown = multiply(ctm, &self.rotation);
        let page_size = self.page_size;
        if stroked {
            for &(from, to) in &self.segments {
                let a = transform(from, &shown);
                let b = transform(to, &shown);
                push_segment(a, b, MIN_STROKE_LEN, page_size, out);
            }
        } else if filled && matches!(self.segments.len(), 3 | 4) {
            push_filled_bar(&self.segments, &shown, page_size, out);
        }
        for &rect in &self.rects {
            push_rect(rect, &shown, stroked, filled, page_size, out);
        }
        self.clear();
    }
}

const fn transform((x, y): Point, m: &Matrix) -> Point {
    (x.mul_add(m[0], y.mul_add(m[2], m[4])), x.mul_add(m[1], y.mul_add(m[3], m[5])))
}

fn push_rule(mut rule: Rule, (page_w, page_h): (f64, f64), out: &mut Vec<Rule>) {
    if out.len() >= MAX_RULES
        || !rule.at.is_finite()
        || !rule.start.is_finite()
        || !rule.end.is_finite()
    {
        return;
    }
    let (at_max, span_max) = if rule.horizontal { (page_h, page_w) } else { (page_w, page_h) };
    if rule.at < -2.0 || rule.at > at_max + 2.0 {
        return;
    }
    rule.start = rule.start.max(0.0);
    rule.end = rule.end.min(span_max);
    if rule.end - rule.start >= MIN_STROKE_LEN {
        out.push(rule);
    }
}

fn push_segment(
    a: (f64, f64),
    b: (f64, f64),
    min_len: f64,
    page_size: (f64, f64),
    out: &mut Vec<Rule>,
) {
    let dx = (b.0 - a.0).abs();
    let dy = (b.1 - a.1).abs();
    if dy <= AXIS_TOL && dx >= min_len {
        push_rule(
            Rule {
                horizontal: true,
                at: f64::midpoint(a.1, b.1),
                start: a.0.min(b.0),
                end: a.0.max(b.0),
            },
            page_size,
            out,
        );
    } else if dx <= AXIS_TOL && dy >= min_len {
        push_rule(
            Rule {
                horizontal: false,
                at: f64::midpoint(a.0, b.0),
                start: a.1.min(b.1),
                end: a.1.max(b.1),
            },
            page_size,
            out,
        );
    }
}

fn push_filled_bar(
    segments: &[Segment],
    shown: &Matrix,
    page_size: (f64, f64),
    out: &mut Vec<Rule>,
) {
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &(from, to) in segments {
        let a = transform(from, shown);
        let b = transform(to, shown);
        let dx = (b.0 - a.0).abs();
        let dy = (b.1 - a.1).abs();
        if dx > AXIS_TOL && dy > AXIS_TOL {
            return;
        }
        for (px, py) in [a, b] {
            min_x = min_x.min(px);
            max_x = max_x.max(px);
            min_y = min_y.min(py);
            max_y = max_y.max(py);
        }
    }
    let rw = max_x - min_x;
    let rh = max_y - min_y;
    if rh <= MAX_RULE_THICKNESS && rw >= MIN_FILL_LEN {
        push_rule(
            Rule { horizontal: true, at: f64::midpoint(min_y, max_y), start: min_x, end: max_x },
            page_size,
            out,
        );
    } else if rw <= MAX_RULE_THICKNESS && rh >= MIN_FILL_LEN {
        push_rule(
            Rule { horizontal: false, at: f64::midpoint(min_x, max_x), start: min_y, end: max_y },
            page_size,
            out,
        );
    }
}

fn push_rect(
    [x, y, w, h]: [f64; 4],
    shown: &Matrix,
    stroked: bool,
    filled: bool,
    page_size: (f64, f64),
    out: &mut Vec<Rule>,
) {
    let p0 = transform((x, y), shown);
    let p1 = transform((x + w, y), shown);
    let p2 = transform((x + w, y + h), shown);
    let p3 = transform((x, y + h), shown);
    let aligned = |a: (f64, f64), b: (f64, f64)| {
        (a.0 - b.0).abs() <= AXIS_TOL || (a.1 - b.1).abs() <= AXIS_TOL
    };
    if !aligned(p0, p1) || !aligned(p1, p2) {
        return;
    }
    let min_x = p0.0.min(p1.0).min(p2.0).min(p3.0);
    let max_x = p0.0.max(p1.0).max(p2.0).max(p3.0);
    let min_y = p0.1.min(p1.1).min(p2.1).min(p3.1);
    let max_y = p0.1.max(p1.1).max(p2.1).max(p3.1);
    let rw = max_x - min_x;
    let rh = max_y - min_y;

    if rh <= MAX_RULE_THICKNESS && rw >= MIN_FILL_LEN && (stroked || filled) {
        push_rule(
            Rule { horizontal: true, at: f64::midpoint(min_y, max_y), start: min_x, end: max_x },
            page_size,
            out,
        );
    } else if rw <= MAX_RULE_THICKNESS && rh >= MIN_FILL_LEN && (stroked || filled) {
        push_rule(
            Rule { horizontal: false, at: f64::midpoint(min_x, max_x), start: min_y, end: max_y },
            page_size,
            out,
        );
    } else if stroked && rw >= MIN_STROKE_LEN && rh >= MIN_STROKE_LEN {
        push_rule(Rule { horizontal: true, at: max_y, start: min_x, end: max_x }, page_size, out);
        push_rule(Rule { horizontal: true, at: min_y, start: min_x, end: max_x }, page_size, out);
        push_rule(Rule { horizontal: false, at: min_x, start: min_y, end: max_y }, page_size, out);
        push_rule(Rule { horizontal: false, at: max_x, start: min_y, end: max_y }, page_size, out);
    }
}
