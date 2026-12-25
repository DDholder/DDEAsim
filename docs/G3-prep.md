# G3 联调准备 · 2026-12-25

**四线代码已合并，G3 尚未放行。** 后续开发从合并后的本地 `main` 起步，不要从各自的第四阶段分支续接。依据：[实施计划](04_实施计划.md)与[验收规范](05_验收规范.md)。

## 工作树与交付

以 G2 清理点 `27e265c` 为基线，`integration/g3` 依次合入 A4、N4、C4、P4。工作树名省略 `DDEAsim-`。原分支和工作树保留，不纳入依赖缓存、构建目录、本机 DLL 或临时运行记录。

| 工作树 | 分支与提交 | 交付内容 |
|---|---|---|
| `a4` | `feat/stage-a4` · `119af4f`、`ac678c2` | [桌面宿主](../crates/desktop)、[应用分析](../crates/app)、[画布、示波器和工作台](../ui/packages)、C-Block 编译调试、双端打包及中文界面 |
| `n4` | `feat/stage-n4` · `563e1e2` | [固定门极图腾柱 PFC](N4.md)、冷启动、稳态续算、能量与 THD；稠密 LU 仍为默认，[KLU](../tools/n4-klu) 仅作独立对照 |
| `control-c4` | `feat/control-c4` · `ce05fda` | [固定采样控制回放](C4.md)、PLL、PR、双环、调制保护、两档注入和实测导入 |
| `platform-p4` | `feat/platform-p4` · `5a4aa02` | [模型预览、独立求解、双脉冲、Buck 开环短窗和批量调度](P4.md) |

主工作树 `DDEAsim` 加上以上 4 棵和[此前 11 棵](G2-prep.md)共 16 棵。历史分支均已纳入主线提交历史，`integration/g2` 位于 `1feecd7`，不另占工作树。四线合并点 `6efa944` 的 143 个非共享路径与来源逐一一致；共享的[命令入口](../crates/cli/src/bin/host/mod.rs)保留控制、器件及既有命令，[文档索引](README.md)保留全部分项入口。

## 本机复核结果

Windows x64，Release。`46cd9b3` 在四线合并点上补齐打包和验证清单。以下均为软件基线证据，不替代后续联合工况。

| 范围 | 结果 |
|---|---|
| 工作区 | 9 个 Rust 包，格式、严格 Clippy、构建通过。G2 脚本含旧版互操作通过 395 项，报告所列 5 项外部测试另行通过（4 项真实库、1 项完整记录），合计 400 项。 |
| G1、G2 | G1 五模式跨版对照电压、电流与占空比最大差为零，330 个文件逐字节相同。G2 双入口各 12,001 个事件，9 路波形最大差为零；整定与 LLC 18 点回归通过。 |
| N4、C4 | 独立 KLU 4 项、THD 复算 7 项通过。固定门极冷启动、稳态纯求解、稳态 CSV 各 20 次；稳态电流 THD 0.276487%，禁缓存及三轮 KLU 对照电流和母线电压最大差为零。C4 暖态回放 10,000 拍无封波，保护样例完成，扫频 10 点，实测状态 `pending`。 |
| P4 | ngspice 46 合成模型的双脉冲、开环短窗、前置损坏拒绝及取消通过。20 次批量双脉冲原始波形与单跑逐字节相同；G2 和 P4 报告中 CLI 与器件子进程的摘要分别一致。 |
| A4 | 3 个 Web 包构建、类型检查及 56 项测试通过。WebView2 基础、A3、G2、A4 分别通过 4、6、1、4 项；双端解压运行和安装定义共 3 项通过。两端包内 CLI 各调用外部授权库执行双脉冲，85,680 点原始波形均与 P4 单跑相同。 |

## G3 开工顺序

1. **V10：先对齐功率级与控制器。** 统一 230 V 有效值、50 Hz、400 V 母线、160 Ω、50 kHz。核对[数值段表](../crates/kernel/src/pfc_plant.rs)和[实际门极](../crates/control/src/totem.rs)：N4 中心对齐的 `transfer` 是传能段，C4 边沿对齐的 `duty` 是储能命令。消费四路实际电平，明确 200 ns 死区续流、跨零与封波，不重复调制。仅在接受周期推进控制器，拒步、分段续算和重放对照同一轨迹。
2. **V09：平台与桌面可并行接入。** [现有短窗](../crates/app/src/short_window.rs)为近似波形，[双脉冲入口](../crates/desktop/src/a4_ops.rs)可加载样例。接入 P4 的 `ddea.l2/1` 终态和波形，区分样例、真实求解、实物校准；核实引脚、驱动、寄生、时间戳、预运行初态与能量窗。保留“开环重放（不向 L1 反馈）”。求解失败不能用样例补成成功。
3. **V11：独立对齐频域数据。** [C4](C4.md) 的 `l0/injected` 与 [A4](../crates/app/src/sweep_overlay.rs) 的单曲线输入不同。转换频率、增益和相位单位，保留来源、工况、环路方向、无效点和缺口。以 L1 稳态做两档注入，标注限幅、非线性及跨模式频点；无可追溯样机数据时保持待验。
4. **V10：闭环跑通后接批量和正式记录。** [桌面批量](../crates/app/src/batch.rs)的工程分支会在转换后填写固定统计，不能作为求解证据。按 `caseId` 消费[平台结果](../crates/runtime/src/batch.rs)，映射 `succeeded/skipped` 到 `completed/not_executed`，保留多前置依赖、取消、失败原因、浮点耗时与实际进程峰值。冷启动另测；稳态计时 0.2 s、10,000 拍，核算能量与第 2–40 次谐波。无输出、完整记录、开启 UI 各至少 20 次，报告中位数、P95、内存、输出量、求解统计及逐例对照。
5. **V04、V06：最后做独立安装与回归。** 两端分别在只安装一端的干净环境复测双入口、缺失对端提示、带符号编译、断点、继续、外部取消与故障恢复。便携包解压冒烟和安装定义检查不等于实际安装。`ddea_spice.exe` 随两端打包；ngspice 与 OpenMP 仍按[依赖清单](P4-dependencies.md)单独核验授权，不内置分发。

## 在仓库根目录复现

先按[构建说明](../README.md)安装冻结依赖。画布和示波器从 `dist` 导出类型，切换分支后先重建，避免工作台读到旧声明。

```powershell
pnpm -r --if-present build
pnpm -r --if-present typecheck
pnpm -r --if-present test
cargo fmt --all --check
cargo clippy --workspace --all-targets --release --locked -- -D warnings
python -B tools/verify_g2.py
python -B crates/desktop/tests/webview2_a4.py -v
./packaging/build_bundles.ps1 -SkipBuild
python -B packaging/verify_bundles.py -v
```

[G2 脚本](../tools/verify_g2.py)执行 Release 构建、全工作区测试、恢复发布程序、V06–V08 和 G1 回归，含基础、A3、G2 三组 WebView2。报告逐名列出需外部输入的测试；可追加 `--cpp-cli ../DDEAsim-g1/build/verify/libs/platform/ddea.exe` 验证旧版记录。P4 的四项授权库测试和一项完整记录测试须按 [P4 回归](P4.md#回归与验收边界)单跑。不要在留证过程中并发重链接发布程序。

```powershell
# 数值与控制分项，不启动桌面。控制轨迹较大，另存到新目录。
python -B tools/verify_n4.py --repeats 20 --klu
$out = New-Item -ItemType Directory -Path (Join-Path target ('c4-' + [guid]::NewGuid().ToString('N')))
./target/release/ddea.exe pfc tests/control/c4/pfc.json > "$out/pfc.json"
./target/release/ddea.exe pfc tests/control/c4/protection.json > "$out/protection.json"
./target/release/ddea.exe sweep tests/control/c4/sweep.json > "$out/sweep.json"
./target/release/ddea.exe device-preview tests/platform/p4/double.json
# 按 P4 文档核验并设置 DDEA_NGSPICE、DDEA_NGSPICE_SHA256 后运行：
python -B tools/verify_p4.py --repeat 20
```
