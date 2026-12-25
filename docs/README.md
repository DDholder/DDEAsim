# DDEAsim · 电力电子与数字控制联合仿真

当前分支：[G3 首轮联调与复现](G3.md) · [G3 四线合并基线](G3-prep.md) · [Rust 工作区构建与回归](../README.md) · [G2 桌面联调、示例与验收](G2.md) · [G2 合并历史](G2-prep.md)。[C++ G1 基线](G1.md)仅在历史提交 `4a5e647` 中复现。

**G1 性能**　[实测报告](G1-performance.md) · [问题与优化待办](G1-optimization-todo.md)

**N3 数值内核**　[半桥 LLC 模型、接入与 V08 边界](N3.md) · [双步长与独立参考数据](N3-v08.csv)

**N4 数值内核**　[图腾柱 PFC 长时续算、KLU 对照与 V10 数值分项](N4.md) · [原始计时和误差](N4-v10.json)

**C3 控制算法**　[Buck 整定命令、多速率与 LLC 变频交接](C3.md)

**C4 控制算法**　[PFC 双环参考轨迹、逐频注入与实测对照](C4.md)

**P3 工程实例化**　[双入口样例、冻结计划与 A3 接入](P3.md)

**P4 器件作业**　[双脉冲、开环短窗、批量调度及平台验证](P4.md) · [Windows 求解库与分发清单](P4-dependencies.md)

**A4 桌面应用**　[工作台](../ui/packages/workbench) · [模型、批量与扫频样例](../tests/app/fixtures/a4) · [桌面联调测试](../crates/desktop/tests/webview2_a4.py) · [统一打包](../packaging)

**原理图编辑器**　[DDEAsim 原理图编辑器核心架构重构方案](DDEAsim%20原理图编辑器核心架构重构方案.md) · [实施记录与验收证据](原理图编辑器重构实施记录.md)

**求解器拓扑编译层**　[DDEAsim 求解器拓扑编译层重构方案](DDEAsim%20求解器拓扑编译层重构方案.md) · [阶段计划](DDEAsim%20求解器拓扑编译层重构方案.md#阶段计划) · [验收矩阵](DDEAsim%20求解器拓扑编译层重构方案.md#验收矩阵) · [操作、实施记录与验收证据](求解器拓扑编译层重构实施记录.md)

**预研参考（未排期）**　[电力电子 PCB 仿真：直流压降、寄生提取、器件联算与电热验证](PCB仿真预研.md)

**PCB 仿真专项**　[总体设计与实施计划](PCB%20仿真总体设计与实施计划.md) · [五版路线与交付条件](PCB%20仿真总体设计与实施计划.md#roadmap) · [V1.0 直流](PCB%20仿真总体设计与实施计划.md#tasks) · [V1.5 稳态热](PCB%20仿真总体设计与实施计划.md#thermal-steady) · [V2.0 寄生与联合](PCB%20仿真总体设计与实施计划.md#parasitics) · [V2.5 瞬态电热](PCB%20仿真总体设计与实施计划.md#thermal-transient) · [V3.0 电源完整性与传导 EMI](PCB%20仿真总体设计与实施计划.md#pi-emi)

**PCB 仿真验证**　[同板演示与公开基准](PCB%20仿真公开基准与数据对照.md#demo) · [实测缺口与补测清单](PCB%20仿真公开基准与数据对照.md#measurements) · [V1.0 数值判据](PCB%20仿真总体设计与实施计划.md#criteria) · [V1.0 验收矩阵](PCB%20仿真总体设计与实施计划.md#cases) · [参考样板用例](PCB%20仿真总体设计与实施计划.md#reference-cases) · [测试资料与离线校验](../tests/pcb/README.md) · [实施记录与验收证据](PCB%20仿真实施记录与验收证据.md)

DDEAsim 在一个工作台内提供**电路**（`.ddec`）和**控制算法**（`.ddea`）两个功能组件，共享模型、原生 C 控制器、示波器和无头运行时。两类工程都能作为组合实验入口。历史报告中的分包记录仅说明当时的测试范围，不代表当前发行方式。

| 阅读入口 | 解决的问题 |
|---|---|
| [01 产品需求](01_产品需求.md) | 用户能完成什么任务，哪个版本交付，如何追踪到测试 |
| [02 系统架构与工程接口](02_系统架构与工程接口.md) | 进程、模块、工程互引、编译产物和 C ABI 如何协作 |
| [03 仿真内核与控制规范](03_仿真内核与控制规范.md) | 电路方程、换流、外设时序与分析指标如何计算 |
| [04 实施计划](04_实施计划.md) | 哪些任务能并行，何时集成，哪些延误影响交付 |
| [05 验收规范](05_验收规范.md) | 如何建立基准、复现实验和判定通过 |
| [06 数值内核详细设计](06_数值内核详细设计.md) | N1–N4 的子需求、求解与换流框架、模块契约和集成证据 |
| [07 控制算法详细设计](07_控制算法详细设计.md) | C1–C4 的控制图、固件与外设、算法整定、双环与扫频如何实现和验证 |
| [08 平台运行时详细设计](08_平台运行时详细设计.md) | P1–P4 如何锁定工程、隔离执行、保存与恢复记录、调度器件和批量作业 |
| [09 桌面应用详细设计](09_桌面应用详细设计.md) | A1–A4 如何实现波形与差异回归、共用画布与工程互引、模型扫频对照与统一打包 |

![系统框架与进程边界](figures/system.svg)

**图纸**　[实例结构](figures/instances.svg) · [控制时序](figures/timing.svg) · [依赖网络](figures/dependencies.svg) · [甘特图](figures/gantt.svg)

**数值内核**　[功能结构](figures/kernel-structure.svg) · [模块接口](figures/kernel-modules.svg) · [单步运行](figures/kernel-runtime.svg) · [子任务依赖](figures/kernel-plan.svg) · [分工与排期](04_实施计划.md#数值内核子计划)

**控制算法**　[功能结构](figures/control-structure.svg) · [模块接口](figures/control-modules.svg) · [触发与提交](figures/control-runtime.svg) · [PFC 双环](figures/control-pfc.svg) · [子任务依赖](figures/control-plan.svg) · [分工与排期](04_实施计划.md#控制算法子计划)

**平台运行时**　[功能结构](figures/platform-structure.svg) · [进程与接口](figures/platform-modules.svg) · [作业生命周期](figures/platform-runtime.svg) · [记录与恢复](figures/platform-recording.svg) · [子任务依赖](figures/platform-plan.svg) · [分工与排期](04_实施计划.md#平台运行时子计划)

**桌面应用**　[功能结构](figures/app-structure.svg) · [模块与接口](figures/app-modules.svg) · [交互闭环](figures/app-runtime.svg) · [工程互引与对照](figures/app-workbench.svg) · [子任务依赖](figures/app-plan.svg) · [分工与排期](04_实施计划.md#桌面应用子计划)

**追踪规则**　产品需求用 R 编号，数值、控制、平台、应用子需求分别用 K、CA、RT、AP 编号，实施用工作包编号，集成用 G 编号，验收用 V 编号。产品范围以 01 为准，接口与执行语义分别由 02、03 定义，工期只在 04 维护，判定阈值只在 05 维护。文档描述产品目标，当前可独立执行的数值基准见 [TR-BDF2 算例](../crates/kernel/tests/trbdf2_reference.rs)。
