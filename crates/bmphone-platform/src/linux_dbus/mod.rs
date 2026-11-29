//! MODULE_CONTRACT: Safe-Rust Linux D-Bus desktop adapters (`single_instance`, `theme`, `notifications`, `file_picker`) over `dbus::blocking::Connection`.
//! INVARIANTS: `#![forbid(unsafe_code)]`; degrades gracefully without panicking or failing startup when no session D-Bus daemon is present; never blocks UI frames on D-Bus IPC.
//! SAFETY_AND_RT: All D-Bus round-trips execute on dedicated background worker threads communicating via non-blocking channels and atomics.

pub mod file_picker;
pub mod notifications;
pub mod single_instance;
pub mod theme;

pub use file_picker::{spawn_ringtone_file_picker, LinuxFileDialogBackend};
pub use notifications::LinuxNotificationBackend;
pub use single_instance::{
    acquire_or_forward_single_instance, has_status_notifier_watcher, request_quit_running_instance,
    InstanceWakeEvent, SingleInstanceHandle, SingleInstanceOutcome,
};
pub use theme::LinuxThemeDetector;
