//! Asking the operating system not to sleep while a swap is in flight.
//!
//! What this is for: a swap that has started cannot be abandoned safely. A
//! seller holding a buyer's payment has to settle or cancel it, and a buyer
//! who has paid has to claim. If the computer idles into sleep in the middle,
//! the application is not running and neither happens until it wakes.
//!
//! What this is **not**: protection. It stops the *idle* timer, nothing more.
//! It does not stop a deliberate sleep, a lid closing, a shutdown, a crash,
//! a power cut or the network going away. Nothing in a desktop application
//! can; that is what a machine that stays on is for (see `docs/LIMITATIONS.md`).
//!
//! Implemented on Windows only. On macOS and Linux [`Awake::hold`] does
//! nothing at all, and says so in the log the first time.

use std::sync::mpsc::{self, Sender};

/// A handle on the request. Dropping it releases the request.
pub struct Awake {
    tx: Sender<bool>,
    held: std::sync::atomic::AtomicBool,
}

impl Awake {
    /// Start the thread that owns the request.
    ///
    /// It has to be one thread for the whole life of the request: on Windows
    /// the execution state belongs to the thread that set it, and an async
    /// task moves between worker threads, which would leave the request set
    /// on whichever thread happened to run it.
    pub fn start() -> Awake {
        let (tx, rx) = mpsc::channel::<bool>();
        std::thread::Builder::new()
            .name("evrlight-awake".into())
            .spawn(move || {
                let mut held = false;
                while let Ok(wanted) = rx.recv() {
                    if wanted != held {
                        set(wanted);
                        held = wanted;
                    }
                }
                // The application is closing; leave nothing behind.
                if held {
                    set(false);
                }
            })
            .expect("a thread for the sleep request");
        Awake { tx, held: std::sync::atomic::AtomicBool::new(false) }
    }

    /// Ask for the computer to stay awake, or stop asking. Repeating the
    /// current answer costs nothing.
    pub fn hold(&self, wanted: bool) {
        if self.held.swap(wanted, std::sync::atomic::Ordering::Relaxed) != wanted {
            let _ = self.tx.send(wanted);
        }
    }
}

#[cfg(windows)]
fn set(wanted: bool) {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};

    // ES_CONTINUOUS alone puts the state back to normal. ES_SYSTEM_REQUIRED
    // with it keeps the computer from idling into sleep; the display is
    // deliberately left alone, so the screen still turns off and locks.
    let flags = if wanted { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
    // Returns the previous state, or 0 on failure. Nothing here depends on
    // it having worked, so a failure is only worth a line in the log.
    if unsafe { SetThreadExecutionState(flags) } == 0 {
        tracing::warn!("Windows refused the sleep request");
    } else if wanted {
        tracing::info!("asked Windows not to sleep: a swap is in flight");
    } else {
        tracing::info!("stopped asking Windows to stay awake");
    }
}

#[cfg(not(windows))]
fn set(wanted: bool) {
    if wanted {
        tracing::info!("not asking this system to stay awake: only implemented on Windows");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The thread is the point: the same one has to set and clear the
    /// request, and saying the same thing twice must not reach it twice.
    #[test]
    fn repeated_answers_are_not_passed_on() {
        let (tx, rx) = mpsc::channel::<bool>();
        let awake = Awake { tx, held: std::sync::atomic::AtomicBool::new(false) };
        awake.hold(false);
        awake.hold(true);
        awake.hold(true);
        awake.hold(false);
        drop(awake);
        assert_eq!(rx.iter().collect::<Vec<_>>(), vec![true, false]);
    }

    #[test]
    fn the_thread_starts_and_takes_both_answers() {
        let awake = Awake::start();
        awake.hold(true);
        awake.hold(false);
    }
}
