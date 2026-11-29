//! MODULE_CONTRACT: Process-wide `SIGINT` / `SIGTERM` termination signal handler for graceful SIP un-registration and clean exit.
//! INVARIANTS: `#![forbid(unsafe_code)]`; uses safe-Rust `ctrlc` termination wrapper (`AtomicBool` latch); first signal requests graceful shutdown, second signal exits immediately (`130`).
//! SAFETY_AND_RT: Async-signal-safe atomic flag store only; zero locks, I/O, or allocations inside the OS signal callback.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Registers a `SIGINT` / `SIGTERM` handler returning an atomic flag set to `true` on termination request.
pub fn install_termination_handler() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(false));
    let cb_flag = Arc::clone(&flag);
    let _ = ctrlc::set_handler(move || {
        if cb_flag.swap(true, Ordering::AcqRel) {
            // Second Ctrl+C / SIGTERM force-exits if network shutdown stalls.
            std::process::exit(130);
        }
    });
    flag
}
