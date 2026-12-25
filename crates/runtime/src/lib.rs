//! Worker protocol, run control, and host trust decisions.

pub mod batch;
pub mod device;
pub mod pcb;
#[cfg(not(windows))]
mod portable;
mod process;
mod session;
pub mod switching;
mod trust;
pub mod window;
#[cfg(windows)]
mod windows;

pub use ddea_record::{RunResult, authorize_builtin};
pub use process::{WorkerProcess, serve_worker};
pub use session::{InterruptHandle, RunSession};
pub use trust::{BuildInputs, NativeAction, NativeBoundary, TrustGate, build_cache_key};
