//! Scheduler tests, split by what they cover: message scheduling, scripts, where a
//! job's words land, retention of the threads a job opened, and the job's `target` field.

use super::*;

mod delivery;
mod messages;
mod retention;
mod scripts;
mod targets;
