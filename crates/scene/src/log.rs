//! Where this crate's messages go: the console, unless the program sends them elsewhere.

use std::sync::OnceLock;

static SINK: OnceLock<fn(&str)> = OnceLock::new();

/// Sends all later messages to `sink`, from any thread. Only the first call counts.
pub fn send_to(sink: fn(&str)) {
    let _ = SINK.set(sink);
}

pub(crate) fn write(message: &str) {
    match SINK.get() {
        Some(sink) => sink(message),
        None => println!("{message}"),
    }
}
