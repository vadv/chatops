//! Scheduler tests, split by what they cover: message scheduling, scripts, where a
//! job's words land, retention of the threads a job opened, the week of an ordinary
//! one, and the job's `target` field.

use super::*;

mod delivery;
mod messages;
mod retention;
mod scripts;
mod sweep;
mod targets;

// Moves publish synchronously before returning. No sleeps, and no silent event loss.
fn bus_events(bus: &mut broadcast::Receiver<Value>) -> Vec<Value> {
    let mut events = Vec::new();
    loop {
        match bus.try_recv() {
            Ok(event) => events.push(event),
            Err(broadcast::error::TryRecvError::Empty) => return events,
            Err(e) => panic!("lost bus event: {e}"),
        }
    }
}

fn deleted_on_bus(bus: &mut broadcast::Receiver<Value>) -> Value {
    let mut deleted = bus_events(bus)
        .into_iter()
        .filter(|event| event["type"] == "thread_deleted");
    let event = deleted.next().expect("thread deletion announced");
    assert!(deleted.next().is_none(), "only one thread deleted");
    event
}

fn no_deletion_on_bus(bus: &mut broadcast::Receiver<Value>) {
    assert!(
        bus_events(bus)
            .iter()
            .all(|event| event["type"] != "thread_deleted")
    );
}
