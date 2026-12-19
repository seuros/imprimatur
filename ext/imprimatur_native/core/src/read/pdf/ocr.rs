//! Optional OCR fallback for scanned PDF pages through a supervised `tesseract`
//! subprocess. Runs on Unix with zero extra crates: PNG bytes stream over
//! `stdin`, and word bounding boxes come back over `stdout` in Tesseract TSV
//! format so the regular layout and two-column pipeline handles reading order,
//! headers, footers, headings and bounds.

#[cfg(test)]
mod tests;

use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use super::content::{Glyph, PageText};
use super::glyphs::push_clean;
use super::render::{RenderOptions, render_page};
use crate::read::Budget;
use crate::{Error, Result};

/// Settings for OCR on PDF pages that carry no text layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrOptions {
    /// Path or executable name of `tesseract` (`"tesseract"` by default).
    pub command: PathBuf,
    /// Tesseract language selector such as `"eng"` or `"eng+ara"`.
    pub language: String,
    /// Longest rendered side in pixels before OCR (`1568` by default).
    pub max_side: u16,
}

impl Default for OcrOptions {
    fn default() -> Self {
        Self {
            command: PathBuf::from("tesseract"),
            language: "eng".to_owned(),
            max_side: RenderOptions::default().max_side,
        }
    }
}

impl OcrOptions {
    /// Sets the Tesseract language selector (for example `"eng"` or `"eng+ara"`).
    #[must_use]
    pub fn language(mut self, language: impl Into<String>) -> Self {
        self.language = language.into();
        self
    }

    /// Sets the `tesseract` executable path or name.
    #[must_use]
    pub fn command(mut self, command: impl Into<PathBuf>) -> Self {
        self.command = command.into();
        self
    }

    /// Sets the longest rendered side in pixels before OCR.
    #[must_use]
    pub const fn max_side(mut self, pixels: u16) -> Self {
        self.max_side = pixels;
        self
    }

    /// Validates options before running an external process.
    ///
    /// # Errors
    /// [`Error::InvalidPdfOption`] when the language, command or pixel size is invalid.
    pub fn validate(&self) -> Result<()> {
        if self.max_side == 0 {
            return Err(Error::InvalidPdfOption("OCR max_side must be positive"));
        }
        if self.command.as_os_str().is_empty() {
            return Err(Error::InvalidPdfOption("OCR command must not be empty"));
        }
        if !valid_language(&self.language) {
            return Err(Error::InvalidPdfOption(
                "OCR language: 1..=64 ASCII letters, digits, _, + or - (no leading -)",
            ));
        }
        Ok(())
    }
}

/// Rasterizes one scanned page and recognizes its words into a [`PageText`]
/// positioned in PDF points.
pub(super) fn recognize_page(
    data: &[u8],
    page_number: u32,
    page_size: (f64, f64),
    images: usize,
    options: &OcrOptions,
    budget: &Budget<'_>,
) -> Result<PageText> {
    options.validate()?;
    budget.check()?;
    let render_options = RenderOptions { max_side: options.max_side, ..RenderOptions::default() };
    let render_limits = budget.remaining_limits();
    let image = render_page(data, page_number, &render_options, &render_limits)?;
    budget.check()?;
    let img_size =
        (f64::from(image.width.unwrap_or(1).max(1)), f64::from(image.height.unwrap_or(1).max(1)));
    let tsv = run_tesseract(&options.command, &options.language, &image.data, budget)?;
    Ok(parse_tsv(&tsv, page_size, img_size, images))
}

const MAX_TSV_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STDERR_BYTES: u64 = 8 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(20);

fn valid_language(language: &str) -> bool {
    !language.is_empty()
        && language.len() <= 64
        && !language.starts_with('-')
        && language
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-'))
}

fn run_tesseract(
    command: &Path,
    language: &str,
    png: &[u8],
    budget: &Budget<'_>,
) -> Result<String> {
    let mut child = Command::new(command)
        .args(["stdin", "stdout", "-l", language, "--psm", "3", "tsv"])
        .env("OMP_THREAD_LIMIT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                io::Error::new(
                    ErrorKind::NotFound,
                    format!(
                        "OCR executable `{}` was not found; install tesseract to use OCR",
                        command.display()
                    ),
                )
            } else {
                error
            }
        })?;

    let mut stdin = child.stdin.take();
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let (status, out_bytes, err_bytes, interrupted) = thread::scope(|scope| {
        let writer = scope.spawn(move || {
            if let Some(mut pipe) = stdin.take()
                && let Err(error) = pipe.write_all(png)
                && error.kind() != ErrorKind::BrokenPipe
            {
                return Err(error);
            }
            Ok(())
        });
        let out_reader = scope.spawn(move || read_capped(stdout.as_mut(), MAX_TSV_BYTES));
        let err_reader = scope.spawn(move || read_capped(stderr.as_mut(), MAX_STDERR_BYTES));

        let wait_result = supervise(&mut child, budget);
        let _ = writer.join();
        let out_bytes = out_reader.join().unwrap_or_else(|_| Ok((Vec::new(), false)));
        let err_bytes = err_reader.join().unwrap_or_else(|_| Ok((Vec::new(), false)));
        match wait_result {
            Ok(status) => (Some(status), out_bytes, err_bytes, None),
            Err(error) => (None, out_bytes, err_bytes, Some(error)),
        }
    });

    if let Some(error) = interrupted {
        return Err(error);
    }
    let (stdout_data, stdout_capped) = out_bytes?;
    let (stderr_data, _) = err_bytes?;
    if stdout_capped {
        return Err(Error::LimitExceeded("OCR output"));
    }
    let Some(status) = status else {
        return Err(Error::Cancelled);
    };
    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr_data);
        let detail = stderr_text.lines().map(str::trim).find(|line| !line.is_empty());
        let message = detail.map_or_else(
            || format!("tesseract failed with {status}"),
            |line| format!("tesseract failed: {line}"),
        );
        return Err(io::Error::other(message).into());
    }
    Ok(String::from_utf8_lossy(&stdout_data).into_owned())
}

fn read_capped(pipe: Option<&mut impl Read>, limit: u64) -> io::Result<(Vec<u8>, bool)> {
    let Some(pipe) = pipe else {
        return Ok((Vec::new(), false));
    };
    let mut data = Vec::new();
    pipe.take(limit.saturating_add(1)).read_to_end(&mut data)?;
    let capped = u64::try_from(data.len()).unwrap_or(u64::MAX) > limit;
    Ok((data, capped))
}

fn supervise(child: &mut Child, budget: &Budget<'_>) -> Result<std::process::ExitStatus> {
    loop {
        // SIGCHLD can wake Ruby's unblock callback on normal exit; check only
        // elapsed time here so the caller's post-read check delivers real signals.
        if let Some(status) = child.try_wait()? {
            budget.check_time()?;
            return Ok(status);
        }
        if let Err(error) = budget.check() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error);
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Converts Tesseract TSV output (`level == 1` page size, `level == 3`
/// paragraphs, `level == 4` lines, `level == 5` words) into a [`PageText`]
/// scaled to PDF page points.
///
/// Tilt-corrects each `level == 4` line box (`l4_h - |last_mid_y - first_mid_y|`)
/// and uses the paragraph's median corrected line height so slightly skewed
/// scans keep uniform body font sizes and clean paragraph merges.
pub(super) fn parse_tsv(
    tsv: &str,
    page_size: (f64, f64),
    fallback_image_size: (f64, f64),
    images: usize,
) -> PageText {
    let page_size = (page_size.0.max(1.0), page_size.1.max(1.0));
    let mut img_size = (fallback_image_size.0.max(1.0), fallback_image_size.1.max(1.0));
    let mut out = PageText {
        text: String::with_capacity(tsv.len() / 8),
        glyphs: Vec::new(),
        images,
        size: page_size,
        ..PageText::default()
    };
    let mut para_lines: Vec<TsvLine> = Vec::new();
    let mut current_line: Option<TsvLine> = None;
    let mut scratch = Vec::new();
    let mut cleaned = String::new();

    for raw in tsv.lines().skip(1) {
        let Some(row) = parse_tsv_row(raw) else { continue };
        match row.level {
            "1" => {
                finish_line(&mut para_lines, &mut current_line);
                flush_tsv_paragraph(&mut out, &mut para_lines, &mut scratch, img_size);
                if row.width > 0.0 && row.height > 0.0 {
                    img_size = (row.width, row.height);
                }
            }
            "2" | "3" => {
                finish_line(&mut para_lines, &mut current_line);
                flush_tsv_paragraph(&mut out, &mut para_lines, &mut scratch, img_size);
            }
            "4" => {
                finish_line(&mut para_lines, &mut current_line);
                current_line = Some(TsvLine { box_y: (row.top, row.height), words: Vec::new() });
            }
            "5" => {
                let line = current_line.get_or_insert_with(|| TsvLine {
                    box_y: (row.top, row.height),
                    words: Vec::new(),
                });
                push_tsv_word(&mut out.text, &mut cleaned, &mut line.words, &row);
            }
            _ => {}
        }
    }
    finish_line(&mut para_lines, &mut current_line);
    flush_tsv_paragraph(&mut out, &mut para_lines, &mut scratch, img_size);
    out
}

struct TsvRow<'a> {
    level: &'a str,
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    conf: &'a str,
    text: Option<&'a str>,
}

struct TsvLine {
    box_y: (f64, f64),
    words: Vec<TsvWord>,
}

struct TsvWord {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    text: std::ops::Range<u32>,
}

fn finish_line(para_lines: &mut Vec<TsvLine>, current_line: &mut Option<TsvLine>) {
    if let Some(line) = current_line.take()
        && !line.words.is_empty()
    {
        para_lines.push(line);
    }
}

fn parse_tsv_row(raw: &str) -> Option<TsvRow<'_>> {
    let mut fields = raw.split('\t');
    let level = fields.next()?;
    let mut cols = fields.skip(5);
    let left = cols.next()?.parse::<f64>().ok()?;
    let top = cols.next()?.parse::<f64>().ok()?;
    let width = cols.next()?.parse::<f64>().ok()?;
    let height = cols.next()?.parse::<f64>().ok()?;
    let conf = cols.next()?;
    Some(TsvRow { level, left, top, width, height, conf, text: cols.next() })
}

fn push_tsv_word(
    text_buf: &mut String,
    cleaned: &mut String,
    line_words: &mut Vec<TsvWord>,
    row: &TsvRow<'_>,
) {
    if row.width <= 0.0 || row.height <= 0.0 || row.conf.parse::<f64>().is_ok_and(|c| c < 0.0) {
        return;
    }
    let Some(text) = row.text else { return };
    cleaned.clear();
    push_clean(cleaned, text);
    let word = cleaned.trim();
    if word.is_empty() {
        return;
    }
    let start = u32::try_from(text_buf.len()).unwrap_or(u32::MAX);
    text_buf.push_str(word);
    let end = u32::try_from(text_buf.len()).unwrap_or(u32::MAX);
    line_words.push(TsvWord {
        left: row.left,
        top: row.top,
        width: row.width,
        height: row.height,
        text: start..end,
    });
}

fn median_f64(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        f64::midpoint(values[mid - 1], values[mid])
    } else {
        values[mid]
    }
}

fn corrected_line_height(line: &TsvLine, scratch: &mut Vec<f64>) -> f64 {
    scratch.clear();
    scratch.extend(line.words.iter().map(|word| word.height));
    let word_median = median_f64(scratch);
    let (_, raw_h) = line.box_y;
    if raw_h <= 0.0 {
        return word_median;
    }
    let (Some(first), Some(last)) = (line.words.first(), line.words.last()) else {
        return raw_h;
    };
    let tilt = (last.height.mul_add(0.5, last.top) - first.height.mul_add(0.5, first.top)).abs();
    (raw_h - tilt).max(word_median)
}

fn flush_tsv_paragraph(
    out: &mut PageText,
    para_lines: &mut Vec<TsvLine>,
    scratch: &mut Vec<f64>,
    img_size: (f64, f64),
) {
    if para_lines.is_empty() {
        return;
    }
    let (page_width, page_height) = out.size;
    let scale_x = page_width / img_size.0;
    let scale_y = page_height / img_size.1;

    let mut heights: Vec<f64> =
        para_lines.iter().map(|line| corrected_line_height(line, scratch)).collect();
    let para_h = median_f64(&mut heights);
    let size = (para_h * scale_y).max(1.0);

    for line in para_lines.drain(..) {
        let (box_top, box_h) = line.box_y;
        let mid_y = if box_h > 0.0 {
            box_h.mul_add(0.5, box_top)
        } else {
            scratch.clear();
            scratch.extend(line.words.iter().map(|word| word.height.mul_add(0.5, word.top)));
            median_f64(scratch)
        };
        // Equals `top + 0.8 * h` on level lines and stays centered on skewed lines.
        let baseline = para_h.mul_add(0.3, mid_y);
        let y = baseline.mul_add(-scale_y, page_height).clamp(0.0, page_height);
        for word in line.words {
            out.glyphs.push(Glyph {
                x: (word.left * scale_x).clamp(0.0, page_width),
                y,
                width: word.width * scale_x,
                size,
                turns: 0,
                bold: false,
                text: word.text,
            });
        }
    }
}
