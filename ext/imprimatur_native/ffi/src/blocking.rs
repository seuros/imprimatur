//! Work run without the GVL that cannot stop midway (compressing a file):
//! Ruby's other threads keep running, and an interrupt waits for the end.

use std::panic::{AssertUnwindSafe, catch_unwind};

use magnus::{Error, Ruby};

/// Runs interrupted before they start are retried this many times.
pub const MAX_ATTEMPTS: usize = 64;

/// Runs `job` on this thread with the GVL released. Without an unblocking
/// function it runs to its end, and `intr_fail` raises no pending interrupt
/// across these Rust frames. A panic becomes an error: magnus would resume it.
pub fn without_gvl<F: FnOnce() -> T + Send, T>(ruby: &Ruby, job: F) -> Result<T, Error> {
    let mut job = Some(job);
    for _ in 0..MAX_ATTEMPTS {
        let result = ruby
            .nogvl(|_| job.take().map(|job| catch_unwind(AssertUnwindSafe(job))))
            .intr_fail()
            .call()
            .flatten();
        match result {
            Some(Ok(value)) => return Ok(value),
            Some(Err(_)) => {
                return Err(Error::new(
                    ruby.exception_runtime_error(),
                    "imprimatur failed on this archive",
                ));
            }
            // An interrupt was pending, so the job never started: let Ruby
            // handle it (it may raise), then start.
            None => ruby.thread_check_ints()?,
        }
    }
    Err(Error::new(ruby.exception_runtime_error(), "interrupted before it could start"))
}
