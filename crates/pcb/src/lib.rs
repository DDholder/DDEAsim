//! PCB 板级电气、热与频域分析。所有几何与电学量使用 SI，保留 KiCad 的原始坐标方向。
// 诊断跨 CLI、报告和桌面共享可序列化结构，正常计算不分配诊断对象。
#![allow(clippy::result_large_err)]
mod model;
pub use model::*;
pub mod dc;
pub mod emi;
pub mod import;
mod study;
pub use study::*;
mod coupon;
mod geometry;
mod mesh;
pub use coupon::read_board;
pub use geometry::{Prepared, prepare};
mod results;
pub use results::*;
mod overlay;
mod ac;
pub mod parasitics;
pub mod pi;
pub mod thermal;
