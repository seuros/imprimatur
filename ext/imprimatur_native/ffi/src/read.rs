//! `Imprimatur::Native.markdown`, `.content` and `.images`: reading runs
//! without the GVL, so other Ruby threads (and the fibers of a reactor)
//! keep running meanwhile, and a `Thread#raise`, `Timeout` or Ctrl-C
//! cancels it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use imprimatur::read::pdf::{OcrOptions, OcrSession, is_pdf};
use imprimatur::read::{Content, Limits, content, images, json, markdown};
use magnus::{Error, IntoValue, RArray, RString, Ruby};
use serde_json::Value as Json;

use crate::blocking::MAX_ATTEMPTS;
use crate::{argument_error, domain_error};

pub type Keywords = (Option<usize>, Option<u64>, Option<f64>, bool, Option<String>, Option<String>);

/// Called by `Imprimatur.markdown`, which owns the keyword interface.
/// `timeout` is in seconds; `nil` limits keep their defaults. `drop_repeated`
/// drops PDF text repeated at the same spot on most pages, anywhere on the
/// page (watermarks); off by default.
pub fn markdown_native(
    ruby: &Ruby,
    document: RString,
    keywords: Keywords,
) -> Result<RString, Error> {
    let bytes = crate::bytes(document);
    if keywords.5.is_some() && is_pdf(&bytes) {
        let read = read_pdf_ocr(ruby, &bytes, &keywords)?;
        read.ensure_text_layer().map_err(|error| domain_error(ruby, &error))?;
        return Ok(ruby.str_new(&read.to_markdown()));
    }
    let text = without_gvl_bytes(ruby, &bytes, keywords, markdown)?;
    Ok(ruby.str_new(&text))
}

/// Called by `Imprimatur.content`: the structure as JSON, the schema the
/// command line prints, with each formatted cell's look when `styles`.
pub fn content_native(
    ruby: &Ruby,
    document: RString,
    keywords: Keywords,
    styles: bool,
) -> Result<RString, Error> {
    let bytes = crate::bytes(document);
    let read = if keywords.5.is_some() && is_pdf(&bytes) {
        read_pdf_ocr(ruby, &bytes, &keywords)?
    } else {
        without_gvl_bytes(ruby, &bytes, keywords, content)?
    };
    let options = json::Options { styles };
    Ok(ruby.str_new(&Json::Object(json::content_with(&read, options)).to_string()))
}

fn read_pdf_ocr(ruby: &Ruby, bytes: &[u8], keywords: &Keywords) -> Result<Content, Error> {
    let mut session = OcrSession::default();
    loop {
        if let Some(pages) = without_gvl_bytes(ruby, bytes, keywords.clone(), |data, limits| {
            session.step(data, limits)
        })? {
            return Ok(Content::Pdf(pages));
        }
    }
}

/// Called by `Imprimatur.images`: `[data, description]` pairs, the data
/// binary and the description JSON.
pub fn images_native(ruby: &Ruby, document: RString, keywords: Keywords) -> Result<RArray, Error> {
    let found = without_gvl(ruby, document, keywords, |bytes, limits| {
        let mut found = Vec::new();
        images(bytes, limits, |image| {
            let description = Json::Object(json::image(&image)).to_string();
            found.push((image.data, description));
            Ok(())
        })?;
        Ok(found)
    })?;
    let pairs = ruby.ary_new_capa(found.len());
    for (data, description) in found {
        let pair = [
            ruby.str_from_slice(&data).into_value_with(ruby),
            ruby.str_new(&description).into_value_with(ruby),
        ];
        pairs.push(ruby.ary_new_from_values(&pair))?;
    }
    Ok(pairs)
}

/// The limits `Imprimatur.*`'s keywords set, stopped by `cancel`.
fn limits(ruby: &Ruby, cancel: &Arc<AtomicBool>, keywords: Keywords) -> Result<Limits, Error> {
    let (max_input, max_inflated, timeout, drop_repeated, password, ocr) = keywords;
    let mut limits = Limits::default().cancel_on(Arc::clone(cancel)).drop_repeated(drop_repeated);
    if let Some(bytes) = max_input {
        limits = limits.max_input(bytes);
    }
    if let Some(bytes) = max_inflated {
        limits = limits.max_inflated(bytes);
    }
    if let Some(seconds) = timeout {
        let timeout = Duration::try_from_secs_f64(seconds)
            .map_err(|_| argument_error(ruby, "timeout must be a positive number of seconds"))?;
        limits = limits.timeout(Some(timeout));
    }
    if let Some(password) = password {
        limits = limits.password(password);
    }
    if let Some(language) = ocr {
        let options = OcrOptions::default().language(language);
        options.validate().map_err(|error| domain_error(ruby, &error))?;
        limits = limits.ocr(options);
    }
    Ok(limits)
}

/// Runs `job` on the document's bytes on this thread, the GVL released.
pub fn without_gvl<T, F>(
    ruby: &Ruby,
    document: RString,
    keywords: Keywords,
    job: F,
) -> Result<T, Error>
where
    F: FnMut(&[u8], &Limits) -> imprimatur::Result<T> + Send,
{
    let document = crate::bytes(document);
    without_gvl_bytes(ruby, &document, keywords, job)
}

fn without_gvl_bytes<T, F>(
    ruby: &Ruby,
    document: &[u8],
    keywords: Keywords,
    mut job: F,
) -> Result<T, Error>
where
    F: FnMut(&[u8], &Limits) -> imprimatur::Result<T> + Send,
{
    let cancel = Arc::new(AtomicBool::new(false));
    let limits = limits(ruby, &cancel, keywords)?;
    for _ in 0..MAX_ATTEMPTS {
        // `intr_fail` raises no pending interrupt across these Rust frames;
        // Ruby's unblocking function only asks the read to stop. A panic
        // becomes an error: magnus would resume it.
        let result = ruby
            .nogvl(|_| {
                catch_unwind(AssertUnwindSafe(|| job(document, &limits))).unwrap_or_else(|_| {
                    Err(imprimatur::Error::Malformed {
                        format: "document",
                        reason: "the reader failed on it".to_owned(),
                    })
                })
            })
            .unblock(|| cancel.store(true, Ordering::Relaxed))
            .intr_fail()
            .call();
        // In particular, SIGCHLD wakes an isolated render on normal completion.
        // Deliver real Ruby interrupts even when the native job succeeded.
        ruby.thread_check_ints()?;
        match result {
            Some(Ok(value)) => return Ok(value),
            // Cut short by Ruby: raise what Ruby has to raise (Thread#raise,
            // Timeout, Ctrl-C) through the protected check; with nothing to
            // raise, the wakeup was spurious, and the read starts again.
            Some(Err(imprimatur::Error::Cancelled)) if cancel.swap(false, Ordering::Relaxed) => {
                ruby.thread_check_ints()?;
            }
            Some(Err(error)) => return Err(domain_error(ruby, &error)),
            // An interrupt was pending, so the read never started (thread
            // switching sets one too): let Ruby handle it, then start.
            None => ruby.thread_check_ints()?,
        }
    }
    Err(domain_error(ruby, &imprimatur::Error::Cancelled))
}
