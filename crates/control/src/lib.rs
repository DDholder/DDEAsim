//! Continuous and sampled control, peripheral timing, C ABI and the G1 controller.

pub type Tick = u64;
type Result<T> = std::result::Result<T, String>;

mod adc;
pub mod bode;
pub mod buck_tuning;
mod cblock;
mod channel;
mod clock;
pub mod continuous;
mod controller;
pub mod discrete;
pub mod feedthrough;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod firmware;
mod graph;
pub mod injection;
pub mod l1_injection;
pub mod llc;
pub mod loop_analysis;
pub mod measurement;
pub mod multirate;
pub mod pfc;
pub mod pfc_replay;
mod pi;
mod plan;
mod project_ports;
mod pwm;
pub mod sweep;
pub mod synchronization;
pub mod totem;
pub mod tuning;
pub mod unified;
pub use adc::*;
pub use cblock::*;
pub use channel::*;
pub use clock::*;
pub use controller::*;
pub use graph::*;
pub use pi::*;
pub use plan::*;
pub use project_ports::*;
pub use pwm::*;
