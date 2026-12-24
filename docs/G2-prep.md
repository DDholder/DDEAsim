# G2 联调准备 · 2026-12-24

**历史记录：以下内容是 `b6ce414` 时的交接状态。** 其中组合 Buck 的运行限制和待办不代表当前版本，最新运行方法及验证结果见 [G2 桌面联调版](G2.md)。从 Rust G1 `2470dae` 出发，`integration/g2` 的代码合并点为 `0fbd6d2`。依据为 [实施计划](04_实施计划.md) 和 [验收规范第 3 节 V06–V08](05_验收规范.md)。

## 工作树与模块

主工作树 `DDEAsim` 用于集成及回归。另 11 棵沿用原分支，保留现场；构建目录、依赖缓存和本机验收输出不提交。下表工作树名省略 `DDEAsim-`。

| 工作树 | 分支及提交 | 纳入内容 |
|---|---|---|
| `n3` | `feat/stage-n3` · `50fae38` | [N3](N3.md)：磁性器件、Q(V)、PFM、半桥 LLC 与 [V08 扫描](N3-v08.csv) |
| `control-c3` | `feat/control-c3` · `9e1ca3f` | [C3](C3.md)：连续块、离散化、多速率、频响、Buck 整定和变频门极 |
| `platform-p3` | `feat/platform-p3` · `7855ef5` | [P3](P3.md)：引用、参数覆盖、实例隔离、冻结、采样执行与重放 |
| `a3` | `feat/stage-a3` · `4ca7b95` | [A3](../ui/packages/workbench)：双编辑器、画布、工程差异、调参、断点与暂停预览 |
| `rust`、`g1` | `feat/g1-rust` · `2470dae`、`integration/g1` · `4a5e647` | Rust 工作区和原 C++ 联合验收基线 |
| `a1`、`a2` | `feat/stage-a1` · `0ee9d57`、`feat/stage-a2` · `81c4b0e` | 示波器、记录读取、预览和差异回归 |
| `n2`、`control-g1`、`platform-p2` | `feat/stage-n2` · `9e678a4`、`feat/control-g1` · `0b48763`、`feat/platform-p2` · `cc3275d` | 换流、Buck 前联调、工作进程与可恢复记录 |

早期五个功能分支已由 `4a5e647` 按增量集成。逐路径比对后，`b6b75d1` 仅补接历史，文件树与 `2470dae` 一致；未用旧实现覆盖 G1 修复。第三阶段分支按 C3 → P3 → N3 → A3 实际合入。

合并保留了 `tune` 和工程准备两个入口。平台执行计划使用 `ddea_project::InstancePlan`，编辑器计划使用 `ddea_project::tree::InstancePlan`，共享生效参数 `Effective`。暂停预览和正式读回均向解码器传完整冻结快照；[跨线测试](../crates/app/tests/instance_samples.rs)检查同名探针按实例键区分、只显示已发布前缀。

## 复现入口

按[根目录说明](../README.md)完成 Release 和 Web 构建后，在仓库根目录运行：

```powershell
$bin = './target/release'
$case = 'tests/app/fixtures/a3/v06_buck_coupled'
& "$bin/ddea.exe" validate "$case/buck_circuit_entry.ddec"
& "$bin/ddea.exe" validate "$case/buck_control_entry.ddea"
& "$bin/desktop_host.exe" --ui-dir ui/packages/workbench/dist --project "$case/buck_circuit_entry.ddec"
& "$bin/desktop_host.exe" --ui-dir ui/packages/workbench/dist --project "$case/buck_control_entry.ddea"
& "$bin/ddea.exe" tune tests/control/c3/buck.json
python -B crates/desktop/tests/webview2_a3.py -v
```

需要双入口 **CLI 运行与重放** 时用 [P3 离散样例](P3.md#从两个入口复现)，不要把它当作组合 Buck 闭环。该样例实测两入口均 `S=D=4`、4 个事件，两路探针最大绝对误差均为 0，重放 `match=true`，`simulated=false`。

## 本次验证及 G2 待验项

- Windows x64 Release：9 个 Rust 包构建、格式、严格 Clippy 通过。全工作区 271 项通过，含本次由旧版生成记录的互操作测试；独立进程和原生隔离检查通过。3 个 Web 包冻结安装、构建、类型检查通过，Vitest 39 项通过。
- A3 WebView2 6 项通过。双入口计划相同；断点时 `S=D=50`，暂停期间不推进，保存不改变运行快照，恢复后 `S=D=2001`。这些结果覆盖内置工况，不证明任意组合都能执行。
- G1 既有 CLI、桌面与联合验收通过。使用 `verify_rust.py --cpp-cli` 对照原 C++ 版，5 种模式各 200001 点，电压、电流及提交帧占空比最大差值均为 0，330 个文件逐字节一致，两个方向重放成功。

| 顺序 | 已有证据 | G2 需要补齐 |
|---|---|---|
| V06 工程互引 | A3 组合 Buck 两入口经 CLI `validate` 得到相同摘要；桌面可转为内置 Buck 运行。 | **先统一组合工程的执行路径。** 两入口直接 `run` 均返回退出码 5、`trust.denied`（采样实例禁止外部资源）。保持授权边界，为组合 Buck 显式校验并编译运行计划，验证 PI 覆盖确实改变闭环，逐项对照两端事件、探针和重放。 |
| V07 控制分析 | C3 命令行样例工作点为 12 V、1 A；A3 有独立调参接口。 | 用相同输入对照桌面与 C3 的离散参数、频响和多速率时序，再验证从 L0 整定到 L1 运行的参数传递。 |
| V08 变频与软开关 | N3 有合成模型、双步长与独立参考，C3 已验证命令到门极。 | 用实际装载的门极时序联算 LLC，对照开通前电压、钳位与死区边界并显示波形。合成结果不代替样机校准。 |
