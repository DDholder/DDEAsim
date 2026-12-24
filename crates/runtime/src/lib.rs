//! Worker protocol, run control, and host trust decisions.

#[cfg(not(windows))]
mod portable;
mod process;
mod session;
mod trust;
#[cfg(windows)]
mod windows;

pub use ddea_record::{RunResult, authorize_builtin};
pub use process::{WorkerProcess, serve_worker};
pub use session::{InterruptHandle, RunSession};
pub use trust::{BuildInputs, NativeAction, NativeBoundary, TrustGate, build_cache_key};
