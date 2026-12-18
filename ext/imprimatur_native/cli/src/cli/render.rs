use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use imprimatur::read::Limits;
use imprimatur::read::pdf::{self, RenderOptions};
use usage_rs::{Args, RunWith};

use super::limits::LimitFlags;
use crate::app::{self, App, Out, Status};

/// Render PDF pages as PNG images into a directory
///
/// Rasterizes each requested page in pure Rust, including native text, vector
/// graphics and embedded scans, ready for vision models or OCR. Grayscale by
/// default; pass `--color` for RGBA PNGs.
///
/// Files are named after their document: `NAME-p1.png`, `NAME-p2.png`... The
/// paths written are printed, one per line; with `--json`, each page is a JSON
/// object with its format, size and page number.
#[derive(Args, Debug)]
#[usage(
    effect = "write",
    args_override_self = false,
    after_long_help = super::EXIT_STATUS,
    example("imprimatur render -o pages/ scan.pdf", help = "Every page, grayscale PNGs"),
    example("imprimatur render -o pages/ --pages 1,3-5 report.pdf", help = "Selected pages only"),
    example(
        "imprimatur --json render -o pages/ --color --max-side 1024 deck.pdf",
        help = "Color pages, as JSON"
    )
)]
pub struct Render {
    /// PDF documents to render; `-` reads standard input
    #[usage(arg, required, value_name = "FILE", value_hint = usage_rs::ValueHint::FilePath)]
    pub files: Vec<PathBuf>,

    /// Directory to write the PNGs into (created if missing)
    #[usage(short = 'o', long, value_name = "DIR", value_hint = usage_rs::ValueHint::DirPath)]
    pub output: PathBuf,

    /// One-based pages or ranges to render (for example `1,3-5` or `2-`)
    #[usage(long, value_name = "PAGES")]
    pub pages: Option<String>,

    /// Longest output side, in pixels
    #[usage(long, default = "1568", value_name = "PIXELS")]
    pub max_side: u16,

    /// Render in RGBA color instead of grayscale
    #[usage(long)]
    pub color: bool,

    #[usage(flatten)]
    pub limits: LimitFlags,
}

impl RunWith<&App> for Render {
    type Output = ExitCode;

    fn run_with(self, app: &App) -> ExitCode {
        let limits = match self.limits.checked() {
            Ok(limits) => limits,
            Err(status) => return status,
        };
        let (options, selection) = match self.checked_options() {
            Ok(checked) => checked,
            Err(status) => return status,
        };
        if let Err(status) = app::create_dir(&self.output) {
            return status;
        }
        let job = Job { app: *app, output: &self.output, options, selection, limits };
        let mut status = Status::default();
        let mut written = HashSet::new();
        let mut out = Out::new();
        for file in &self.files {
            let mut open = true;
            let result = job.render_file(file, &mut written, &mut out, &mut open);
            if !open {
                break;
            }
            if let Err(error) = result {
                let (failure, still_open) = app.report_failure(&mut out, file, &error);
                status.record(failure);
                if !still_open {
                    break;
                }
            }
        }
        status.exit_code()
    }
}

impl Render {
    fn checked_options(&self) -> Result<(RenderOptions, Option<Vec<PageRange>>), ExitCode> {
        let parsed = self.options().and_then(|options| {
            let selection = self.pages.as_deref().map(parse_pages).transpose()?;
            Ok((options, selection))
        });
        parsed.map_err(|message| {
            eprintln!("imprimatur: {message}");
            ExitCode::from(2)
        })
    }

    fn options(&self) -> Result<RenderOptions, String> {
        if self.max_side == 0 {
            return Err("--max-side must be positive".into());
        }
        Ok(RenderOptions {
            max_side: self.max_side,
            grayscale: !self.color,
            ..RenderOptions::default()
        })
    }
}

struct Job<'a> {
    app: App,
    output: &'a Path,
    options: RenderOptions,
    selection: Option<Vec<PageRange>>,
    limits: Limits,
}

impl Job<'_> {
    fn render_file(
        &self,
        file: &Path,
        written: &mut HashSet<PathBuf>,
        out: &mut Out,
        open: &mut bool,
    ) -> imprimatur::Result<()> {
        let deadline =
            self.limits.timeout_duration().and_then(|timeout| Instant::now().checked_add(timeout));
        let document = app::read(file)?;
        let info = pdf::info(&document, &self.remaining_limits(deadline))?;
        let pages = resolve_pages(self.selection.as_deref(), info.page_count)?;
        let stem = app::stem(file);
        for page in pages {
            let limits = self.remaining_limits(deadline);
            let image = pdf::render_page(&document, page, &self.options, &limits)?;
            let target = app::unique_path(self.output, &format!("{stem}-p{page}"), "png", written);
            fs::write(&target, &image.data)?;
            *open &= if self.app.json {
                out.json(&app::describe_image(file, &target, &image))
            } else {
                out.write(&format!("{}\n", target.display()))
            };
            if !*open {
                return Ok(());
            }
        }
        Ok(())
    }

    fn remaining_limits(&self, deadline: Option<Instant>) -> Limits {
        let Some(deadline) = deadline else {
            return self.limits.clone();
        };
        self.limits.clone().timeout(Some(deadline.saturating_duration_since(Instant::now())))
    }
}

#[derive(Debug, Clone, Copy)]
struct PageRange {
    start: u32,
    end: Option<u32>,
}

fn parse_pages(spec: &str) -> Result<Vec<PageRange>, String> {
    if spec.is_empty() {
        return Err("--pages must not be empty".into());
    }
    let mut ranges = Vec::new();
    for part in spec.split(',') {
        let range = if let Some((left, right)) = part.split_once('-') {
            if left.is_empty() && right.is_empty() {
                return Err(format!("invalid page range `{part}`"));
            }
            let start = if left.is_empty() { 1 } else { parse_page(left)? };
            let end = if right.is_empty() { None } else { Some(parse_page(right)?) };
            if let Some(end) = end
                && end < start
            {
                return Err(format!("page range `{part}` ends before it starts"));
            }
            PageRange { start, end }
        } else {
            let page = parse_page(part)?;
            PageRange { start: page, end: Some(page) }
        };
        ranges.push(range);
    }
    Ok(ranges)
}

fn parse_page(raw: &str) -> Result<u32, String> {
    raw.parse::<u32>()
        .ok()
        .filter(|&page| page > 0)
        .ok_or_else(|| format!("invalid page number `{raw}`: pages start at 1"))
}

fn resolve_pages(selection: Option<&[PageRange]>, page_count: u32) -> imprimatur::Result<Vec<u32>> {
    let Some(ranges) = selection else {
        return Ok((1..=page_count).collect());
    };
    if ranges.iter().any(|range| range.start > page_count) {
        return Err(imprimatur::Error::InvalidPdfOption(
            "page number is past the end of the document",
        ));
    }
    let mut pages = Vec::new();
    let mut seen = HashSet::new();
    for range in ranges {
        let last = range.end.map_or(page_count, |end| end.min(page_count));
        for page in range.start..=last {
            if seen.insert(page) {
                pages.push(page);
            }
        }
    }
    Ok(pages)
}
