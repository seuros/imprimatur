//! PDF inspection, bounded text reads and optional full-page rendering.
//!
//! Every page's content runs through a
//! small interpreter that places each glyph; layout turns the glyphs into
//! lines, paragraphs and headings. Scanned pages have no text layer:
//! they are images, and need OCR.

mod bounded;
mod cmap;
mod content;
mod crypt;
mod document;
mod filter;
mod font;
mod glyphs;
mod images;
mod layout;
mod lexer;
mod object;
#[cfg(test)]
mod tests;
mod xref;

pub use bounded::{Info, PageResult, Pages, ReadOptions, Status, info, pages};
#[cfg(feature = "render")]
mod ocr;
#[cfg(feature = "render")]
pub use ocr::OcrOptions;
#[cfg(feature = "render")]
mod render;
#[cfg(feature = "render")]
pub use render::{RenderOptions, render_page};
#[cfg(all(feature = "isolation", unix))]
pub mod isolation;

#[cfg(feature = "render")]
use std::time::Instant;

use super::Budget;
#[cfg(feature = "render")]
use super::Limits;
use super::content::Page;
#[cfg(feature = "render")]
use crate::Error;
use crate::Result;
use content::{Fonts, PageText};
use document::Document;
pub(super) use images::images;
use xref::is_limit;

/// `%PDF-` within the first kilobyte, where readers look for it.
#[must_use]
pub fn is_pdf(document: &[u8]) -> bool {
    document[..document.len().min(1024)].windows(5).any(|window| window == b"%PDF-")
}

struct ExtractedPages {
    lines: Vec<layout::PageLines>,
    labels: Option<Vec<Option<String>>>,
    #[cfg(feature = "render")]
    pending_ocr: Vec<(usize, (f64, f64), usize)>,
}

fn extract_pages(data: &[u8], budget: &Budget<'_>) -> Result<ExtractedPages> {
    let document = Document::open(data, budget)?;
    let pages = document.pages()?;
    let mut fonts = Fonts::new();
    let mut lines = Vec::with_capacity(pages.len());
    #[cfg(feature = "render")]
    let mut pending_ocr = Vec::new();
    let mut text = PageText::default();
    for (index, page) in pages.iter().enumerate() {
        budget.check()?;
        // A damaged page loses its text, not the document's.
        match content::page_text(&document, page, &mut fonts, &mut text) {
            Ok(()) => {
                let page_lines = layout::lines(&text);
                #[cfg(feature = "render")]
                if page_lines.lines.is_empty() && page_lines.images > 0 && budget.ocr().is_some() {
                    pending_ocr.push((index, text.size, text.images));
                }
                #[cfg(not(feature = "render"))]
                let _ = index;
                lines.push(page_lines);
            }
            Err(error) if is_limit(&error) => return Err(error),
            Err(_) => lines.push(layout::PageLines::default()),
        }
    }
    let labels = document.page_labels(lines.len())?;
    #[cfg(feature = "render")]
    pending_ocr.reverse();
    Ok(ExtractedPages {
        lines,
        labels,
        #[cfg(feature = "render")]
        pending_ocr,
    })
}

pub(super) fn content(data: &[u8], budget: &Budget<'_>) -> Result<Vec<Page>> {
    #[cfg(feature = "render")]
    let mut extracted = extract_pages(data, budget)?;
    #[cfg(not(feature = "render"))]
    let extracted = extract_pages(data, budget)?;
    #[cfg(feature = "render")]
    if let Some(options) = budget.ocr() {
        while let Some((index, page_size, images)) = extracted.pending_ocr.pop() {
            budget.check()?;
            let page_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let recognized =
                ocr::recognize_page(data, page_number, page_size, images, options, budget)?;
            extracted.lines[index] = layout::lines_logical(&recognized);
        }
    }
    Ok(layout::pages(&extracted.lines, extracted.labels.as_deref(), budget.drop_repeated()))
}

/// Incremental PDF reader that runs at most one OCR subprocess per [`Self::step`].
///
/// Keeps parsed pages and the original wall-clock deadline across steps so
/// callers woken by `SIGCHLD` (such as a Ruby GVL unblock callback) can check
/// real interrupts between pages without restarting from page 1.
#[cfg(feature = "render")]
#[doc(hidden)]
#[derive(Default)]
pub struct OcrSession {
    state: Option<OcrSessionState>,
}

#[cfg(feature = "render")]
struct OcrSessionState {
    extracted: ExtractedPages,
    deadline: Option<Instant>,
}

#[cfg(feature = "render")]
impl OcrSession {
    /// Advances the read by one OCR page, returning the finished pages once
    /// every scanned page has been recognized.
    ///
    /// # Errors
    /// As [`crate::read::content`].
    pub fn step(&mut self, data: &[u8], limits: &Limits) -> Result<Option<Vec<Page>>> {
        if self.state.is_none() {
            let budget = Budget::new(limits, data.len())?;
            let extracted = extract_pages(data, &budget)?;
            if extracted.pending_ocr.is_empty() {
                return Ok(Some(layout::pages(
                    &extracted.lines,
                    extracted.labels.as_deref(),
                    budget.drop_repeated(),
                )));
            }
            self.state = Some(OcrSessionState { extracted, deadline: budget.deadline() });
        }
        let Some(state) = self.state.as_mut() else {
            return Err(Error::InvalidPdfOption("OCR session has already finished"));
        };
        let step_limits = match state.deadline {
            Some(deadline) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(Error::LimitExceeded("time"));
                }
                limits.clone().timeout(Some(remaining))
            }
            None => limits.clone(),
        };
        let budget = Budget::new(&step_limits, data.len())?;
        budget.check()?;
        if let Some(&(index, page_size, images)) = state.extracted.pending_ocr.last() {
            if let Some(options) = budget.ocr() {
                let page_number = u32::try_from(index + 1).unwrap_or(u32::MAX);
                let recognized =
                    ocr::recognize_page(data, page_number, page_size, images, options, &budget)?;
                state.extracted.pending_ocr.pop();
                state.extracted.lines[index] = layout::lines_logical(&recognized);
            } else {
                state.extracted.pending_ocr.clear();
            }
        }
        if state.extracted.pending_ocr.is_empty()
            && let Some(finished) = self.state.take()
        {
            return Ok(Some(layout::pages(
                &finished.extracted.lines,
                finished.extracted.labels.as_deref(),
                budget.drop_repeated(),
            )));
        }
        Ok(None)
    }
}
