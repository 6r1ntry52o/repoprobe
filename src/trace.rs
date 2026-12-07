//! `REPOPROBE_TRACE=1`: every timed step writes `trace <ms> ms <name>` to stderr when it ends, so
//! a slow status on a large repository says where the time went (stdout stays the JSON).

use std::sync::OnceLock;
use std::time::Instant;

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("REPOPROBE_TRACE").is_ok_and(|value| !value.is_empty() && value != "0")
    })
}

/// Times a step until it is dropped.
pub struct Span {
    name: Option<String>,
    started: Instant,
}

pub fn span(name: impl FnOnce() -> String) -> Span {
    Span {
        name: enabled().then(name),
        started: Instant::now(),
    }
}

/// One line now, without a time.
pub fn note(name: impl FnOnce() -> String) {
    if enabled() {
        eprintln!("trace         {}", name());
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(name) = &self.name {
            eprintln!("trace {:>7} ms {name}", self.started.elapsed().as_millis());
        }
    }
}
