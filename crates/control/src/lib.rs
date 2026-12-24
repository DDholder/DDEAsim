//! Discrete control primitives, C ABI adapter, and the G1 controller.

pub type Tick = u64;
type Result<T> = std::result::Result<T, String>;

mod adc;
mod cblock;
mod channel;
mod clock;
mod controller;
#[cfg(all(windows, target_arch = "x86_64", target_env = "msvc"))]
mod firmware;
mod graph;
mod pi;
mod plan;
mod project_ports;
mod pwm;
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
