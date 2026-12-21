//! Scheduled injections: the records as the API shows them, the scheduler that looks
//! every few seconds, and the running of one — a message into a thread, or a script in
//! the sandbox with its memory and a way to wake threads.

use super::*;

mod records;
mod retention;
mod run;
/// The id of the record a dry run never writes.
const DRY_RUN: &str = "dry-run";

/// A script's run, for as long as it lasts: the job is not run over meanwhile.
struct Running<'a>(&'a Mutex<HashSet<String>>, String);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.1);
    }
}

/// A `once` in the past would sit there enabled and never run: said, not scheduled.
fn check_not_past(schedule: &Schedule) -> Result<(), AppError> {
    match schedule {
        Schedule::Once(at) if *at < OffsetDateTime::now_utc() => Err(AppError::bad_request(
            "that time is in the past: give a time to come, as in `once 2026-12-02T09:00:00Z`",
        )),
        _ => Ok(()),
    }
}

/// A scheduled run over: the next one is counted from now, and `once` has had its run.
fn advance(job: &mut Job) {
    let schedule = cron::parse(&job.schedule);
    job.next_run = schedule
        .as_ref()
        .ok()
        .and_then(|s| s.next_after(OffsetDateTime::now_utc()))
        .map(|t| cron::stamp(&t));
    if matches!(schedule, Ok(Schedule::Once(_))) {
        job.enabled = false;
        job.next_run = None;
    }
}

/// The start of a text, to a point, with a word of what is left out.
fn cut(text: &str, max: usize) -> String {
    let mut out: String = text.chars().take(max).collect();
    let left = text.chars().count().saturating_sub(max);
    if left > 0 {
        out.push_str(&format!("\n… [+{left} characters]"));
    }
    out
}

fn check_if_busy(value: Option<&str>) -> Result<String, AppError> {
    match value {
        None => Ok(jobs::SKIP_IF_BUSY.to_string()),
        Some(v) if v == jobs::SKIP_IF_BUSY || v == jobs::QUEUE_IF_BUSY => Ok(v.to_string()),
        Some(_) => Err(AppError::bad_request("`if_busy` must be `skip` or `queue`")),
    }
}

fn check_target(value: Option<&str>) -> Result<String, AppError> {
    match value {
        None => Ok(jobs::TARGET_THREAD.to_string()),
        Some(v) if v == jobs::TARGET_THREAD || v == jobs::TARGET_NEW_THREAD => Ok(v.to_string()),
        Some(_) => Err(AppError::bad_request(
            "`target` must be `thread` or `new_thread`",
        )),
    }
}

#[cfg(test)]
mod tests;
