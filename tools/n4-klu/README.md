# N4d：独立 KLU 对照

本目录是单独的 Cargo 工作区。只有这个本地基准程序链接 SuiteSparse；产品的工作区、内核和默认稠密路径不依赖它。从仓库根目录运行（需 Rust 2024 和本机 C 编译器；已验证 Windows x64 MSVC）：

```sh
cargo test --locked --manifest-path tools/n4-klu/Cargo.toml --target-dir target/n4-klu
cargo run --locked --release --manifest-path tools/n4-klu/Cargo.toml --target-dir target/n4-klu
```

成功时标准输出为单行 JSON。公共入口 `pfc::compare_backend` 先将一个工频周期的稠密样本原序回放，再从相同快照用两个后端分别推进十个工频周期，核对状态、预约和事件。两次 KLU 测量各用一个冷缓存，失败即退出，不切到其他后端。这是固定门极轨迹的对照，不代表闭环或整机 V10 验收。

## 来源和许可

- [klu_sys 0.2.0](https://crates.io/crates/klu_sys/0.2.0)（[绑定仓库](https://github.com/pascalkuthe/klu-rs)）的 Rust 绑定声明 Apache-2.0。已核对下载包 SHA-256 与 [Cargo.lock](Cargo.lock) 一致：`bc7f729c295c52f9ad3058f5e61db78bde2b8c6f1e30abf4ccf09d2df4f3a689`。默认构建脚本用 `cc` 静态编译包内 `vendor/` 的 C 源，没有启用 `dynamic`，不搜索系统 KLU。
- 以该包 `vendor/KLU/Include/klu.h` 版本宏为准：SuiteSparse KLU **1.3.9**（2018-03-12），使用实数、32 位索引接口。`vendor/LICENSE.txt` 中 KLU 和 BTF（University of Florida，Timothy A. Davis、Ekanathan Palamadai）为 **LGPL-2.1-or-later**，AMD 和 COLAMD 为 BSD-3-Clause。`vendor/SuiteSparse_config/SuiteSparse_config.c` 声明该目录无许可限制。绑定的许可不能替代所链接 C 库的许可。
- 仅在本地构建以作评测；本仓库不随附原生库或其二进制。若要分发静态链接的可执行文件，须另行核查并满足许可证、版权与免责声明、LGPL 对应源码和允许用户用修改版库重新链接等要求，不能按单一 Apache-2.0 分发。
- [native.rs](src/native.rs) 集中管理 FFI 和句柄释放。包内 Rust 绑定将 `size_t` 定义为 `c_ulong`，在 Win64 过窄；因此按同包头文件提供使用 `usize` 的 `klu_common` 布局，从 `klu_numeric` 读取实际填充和主元。在 x64 上用 Clang `-Xclang -fdump-record-layouts` 核对过大小和偏移，另有编译期断言。更换版本或原生库必须先重新核对 ABI。

## 统计口径

- `dense_replay` 与 `candidate_replay` 来自公共回放；后者的 KLU 分项在 `replay_stats`，独立推进在 `live` 和 `live_stats`。`stage_ns` 是逐次 `solve_stage` 墙钟时间之和，包含输入检查、缓存、均衡、求解和诊断，不含外部对照复算。`csc_ns`、`symbolic_ns`、`factor_ns`、`condition_ns`、`solve_ns` 分别累计 CSC 构造、`klu_analyze`、`klu_factor`、逆矩阵 1-范数检查和阶段 `klu_solve` 的纳秒数；分项不覆盖所有开销。KLU 独立推进也带分项计时，端到端结果包含测量开销。
- 与稠密端相同行列最大值均衡，关闭 KLU 二次缩放。每次分解都检查 U 主元、逐列回代求精确逆 1-范数并检查 `rcond`；每次求解由内核对未缩放方程检查后向误差。失败最多重建一次。默认 LRU 容量 4，键及原矩阵都相同才能复用；换布局或尺寸清空。未命中一律重新做符号分析，不单独缓存结构。`Klu::new(0)` 关闭复用。
- `factorizations` 按稠密基线计入重试；`input_nnz`、`factor_nnz` 按通过质量检查的分解累计，命中不重复计。KLU 用 `lnz + unz - n + nzoff`（含 BTF 非对角块）除以输入非零元数得到 `fill_ratio`；按 KLU 实际存储的结构条目计，数值抵消为零的条目可能不同于稠密非零计数。
- `peak_factor_bytes` 是最大的单个常驻因子，包括 Rust 对象、原矩阵、行列尺度和该因子的 KLU `memusage`；`peak_native_bytes` 是单因子 KLU 自报的 `mempeak`，含其跟踪的临时分配。两者均不是进程 RSS 或整个缓存大小。
