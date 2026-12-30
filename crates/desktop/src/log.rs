//! Where this crate's messages go: the console, unless the program sends them elsewhere.

use std::fmt;
use std::sync::OnceLock;

static SINK: OnceLock<fn(&str)> = OnceLock::new();

/// Sends all later messages to `sink`, from any thread. Only the first call counts.
pub fn send_to(sink: fn(&str)) {
    let _ = SINK.set(sink);
}

pub(crate) fn write(message: fmt::Arguments<'_>) {
    match SINK.get() {
        Some(sink) => sink(&message.to_string()),
        None => println!("{message}"),
    }
}

macro_rules! log {
    ($($part:tt)*) => { crate::log::write(format_args!($($part)*)) };
}
pub(crate) use log;
