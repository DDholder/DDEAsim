# 候选 D 集成构建与本机回归验收

2026 年 12 月 28 日，Windows x64。对应[重构实施记录](控制算法仿真引擎统一与电路联合执行重构实施记录.md)、[候选 C 本机验收](控制联合仿真修正与候选C验收.md)和[短作业优化](控制联合仿真候选C短作业优化.md)。

## 验收结论

**候选 D 通过本机集成、功能与两项短作业性能验收。** 工作区 G2、冻结副本复验和 U9 本机专项均通过。包内程序相对冻结 C 的全程中位耗时在 V06 上降低 12.98%，双速率工况降低 12.33%。跨包重放 16 份记录共 19,472 帧、148,686 条事件，波形和事件流无首差。

**保留两项性能问题。** 两个短作业内核含初始化的首帧略慢。PFC 工作台同批交错复测的全程中位耗时下降，但记录写入中位耗时增加约 29–30 ms。1,000 级电路按既有预算拒绝。结论限于本机已测工况。

**未放行默认切换。** 冻结 C 保留。U9 报告为 `localPassed=true`、`releaseApproved=false`、`defaultChanged=false`。UC31 独立人员盲测、UC32 干净机验收及 UC24 的干净机调试继续搁置。完整 G3、外部器件库、样机和固件平台不在本轮本机软件结论内。

[验收索引](控制联合仿真候选D验收数据/验收索引.json)登记 111 份本机证据、30 份复跑脚本及配置、20 份归档资料的 SHA256。[构建回执](控制联合仿真候选D验收数据/构建回执.json)保留 654 项构建来源和冻结程序指纹，[交付清单](控制联合仿真候选D验收数据/交付清单.json)列出所有包内文件。完整运行记录和程序位于仓库的 `target/acceptance`，清理构建目录会移除这些本机原件。

## 集成方式

1. 在普通发布工作区运行前端类型检查、构建和测试，执行 Rust 格式检查、严格 Clippy 和[完整 G2](../tools/verify_g2.py)。G2 先构建全工作区，运行发布配置的工作区测试，再重新构建以排除测试依赖造成的重链接差异。
2. 新增独立的[优化候选构建脚本](../packaging/build_control_candidate.py)。它核对 G2 实测的全部 10 个程序及库，再用[短作业配置](../packaging/short-jobs.toml)单独编译 `ddea.exe`、`ddea_worker.exe` 和两项计量工具。冻结副本仅替换前两个程序，计量工具留在本机构建目录。普通打包命令和工作区发布配置保持原状。
3. 对冻结副本运行[程序级复验](../tools/verify_control_artifacts.py)，关联同轮 G2 真实工作区测试日志，复核 V07 数据、G1、A3 与 G2 的界面测试。再用[原有便携打包脚本](../packaging/build_bundles.ps1)的 `-SkipBuild` 模式从冻结副本生成 ZIP，逐文件核对归档和解压目录。包内工作台、命令行、工作进程及其他运行时文件须与复验程序对应。
4. [U9 候选检查](../tools/verify_control_candidate.py)同时读取普通工作区 G2 与冻结副本报告。功能和性能以实际包内程序复验。缓存策略研究使用普通发布配置的测试程序，规模和进程内计时使用同源码、同优化配置的独立计量程序，三类证据分列。
5. 冻结 C 仅作为只读参照。跨版本重放向独立副本写入。默认入口保留 `mode=circuit`、`standalone=false`、`peerUnavailable=false`，未改变原工程按版本分派的规则，未启用在线事件跳步。

## 验收判据

- 两项 1 ms 短作业分别要求 D 的全程中位数小于冻结 C，且同轮 D 减 C 的差值中位数小于 0。U0、P95 与峰值工作集作为独立对照。PFC 六档按原 UC29 口径统计，每档 20 次。
- [短作业核对器](../tests/control/short_jobs/equivalence.py)与[跨包核对器](../tests/control/short_jobs/compare_packages.py)要求相同输入下的快照、波形、块索引、事件流、指标和诊断逐字节一致。清单只剔除运行身份字段 `runId`、`projectRoot` 和 `worker.pid`。同时核查每帧时间、微步、事件时刻、同刻顺序、事件值和侧别。
- [包内专项回归](../tests/control/short_jobs/package_cases.py)调用既有独立复算工具，与 U7、U8 留存的完整帧文件核对帧数和 SHA256。独立物理参考采用各专项原有误差界。资源超限、损坏记录、信任拒绝和取消按各自预期状态验收，不能计入成功仿真的数量。

## 构建与冻结结果

本机目录为 `target/acceptance/control-U9-candidate-D-sb82jihp/`。压缩包为其中的 `packages/DDEAsim-win-x64.zip`，大小 19,339,547 B。操作系统、工具版本、完整清单及报告见[验收索引](控制联合仿真候选D验收数据/验收索引.json)。

| 对象 | SHA256 |
|---|---|
| 候选 D 便携包 | `98b55fa098cdc26f5a5dd123c7bffef585f7779c73cf1e962e6bb0e2b6d8f290` |
| D 命令行程序 | `5c5ed8524dab39e7e2638fd11acafb2c40389fc0fe2b080f356e297f6dd81dd7` |
| D 工作进程 | `4cdda9e138502ade78ea398863f5774c520ce93a62bb0c4dc479bf8784bb0207` |
| 冻结 C 便携包 | `02a20aca3012c15e6d04dea4f6ecdc49a5659d9601eb1c327f0e4bf122a41cf3` |

- D 冻结目录与本轮工作区 G2 对比，10 个程序及库中仅上述两个程序不同，两者合计 13,522,432 B。独立重建后的文件摘要与上一次短作业试验不同，故所有复验均重新绑定 D 的实际文件。
- 对比历史 C 与本轮 D，交付文件均为 227 项，路径集合一致。7 项二进制文件因本轮重新构建而不同，其他 220 项一致，包括前端资源、样例、默认入口配置及固件 DLL。历史 C 的 65 份登记证据、原 ZIP 与解包清单逐项核验。构建脚本对 C、D 已有交付目录的重复构建请求均在写入前拒绝。
- 前端类型检查与构建通过。64 个测试文件、557 项测试通过，其中工作台 353 项、画布 128 项、PCB 54 项、示波器 22 项。格式与全工作区发布配置严格 Clippy 通过。Rust 通过 816 项，按 G2 清单忽略 16 项，含 6 项外部依赖和 10 项 PCB 专项。忽略名单另存，不计为通过。
- 普通工作区和冻结副本的 G2 均通过。两批 WebView2 的基础、A3、G2 用例分别为 4、6、13 项。D 另跑 A4 的 4 项。V06 双入口各 12,001 条事件，电压对照 200,001 点，最大绝对误差 0。V07 最大占空比误差 1.11×10⁻¹⁶。V08 的 18 点 LLC 数值文件与历史 C 完全相同。
- 本机运行 18 项 C-Block 测试，调试器定位到 `ddea_step` 与 `native.c` 行号。同轮宿主测试程序调用与 D 交付包相同的原生运行器。首次直接启动未采集到记录，核对器拒绝通过。改用等待子进程退出并完整收集输出的方式复跑，9 份实录最大绝对误差 0，左右侧和暂停恢复时刻通过。

## 数值结果与事件时序

**跨包对照没有首差。** 从[历史 C 索引](控制联合仿真候选C验收索引.json)追溯实际记录，复制 16 份，由 D 的完整工程重放入口生成新记录，逐项比对，共 19,472 帧、148,686 条事件。下表事件为持久化的事件条数。不同统计口径和重复运行不相加。

| 记录组 | 份数 | 帧数 | 事件数 | 核对重点 |
|---|---:|---:|---:|---|
| 第一组已知电路 | 4 | 2,500 | 120 | 连续和离散输出、逐帧时刻 |
| 第二组已知电路 | 4 | 964 | 232 | 双速率、保护、连续反馈、双实例 |
| PI 的 M2、反馈改接、M3 | 3 | 6,003 | 58,216 | 写回、反馈绑定、门极边沿 |
| 滤波 PID 的 M2、反馈改接、M3 | 3 | 6,003 | 58,110 | 滤波状态、每拍值、事件顺序 |
| 工作台电路和控制双入口 | 2 | 4,002 | 32,008 | 两次完整提交与重放 |

1. [跨包逐案摘要](控制联合仿真候选D验收数据/跨包重放.json)包含每份证据的输入、计划、通道数、事件来源及内容摘要。历史独立样例在本轮已知，仅作为本机回归。
2. 从 D 的 ZIP 重新解压，在受限搜索路径下运行[离线检查](../tools/control_portable_check.py)，通过[工作台](../tests/control/portable/workbench.py)从两入口各提交一份新作业。每份 2,001 帧、16,004 条事件，含 2,000 次控制采样和 4,000 条门极事件。[双入口核对](控制联合仿真候选D验收数据/双入口.json)确认新记录、命令行参考、完整重放及 C 留存帧摘要一致。截尾副本仅恢复至 D=1,984、S=2,001，不能续算，完整重放返回 `record.incomplete`。
3. 重新运行[PI 与 PID 贯穿样板](../tests/control/continuity/verify.py)，两份输出的数值和计划均与原样板一致，各 M3 窗口覆盖 200,000 tick、26,001 条事件、4,000 个门极边沿。[逐 tick 和离线事件重建对照](控制联合仿真候选D验收数据/事件时序.json)的最大命令偏差分别为 0、1.11×10⁻¹⁶。首个比较值变化在第 2,900 和第 2,300 tick。第 50,000 tick 的负载切换、装载、门极开通、ADC 触发顺序一致。
4. 独立控制图从空白放置、断点、单步、另存后回开。增益由 0.5 改为 0.25，原作业与新作业限幅输出分别为 0.75 和 0.5625。双环时域最大偏差 2.22×10⁻¹⁶，内外断环各 693 个有效点、33 个越界点。两份用例报告与 C 一致。D 包另通过 6 个拓扑工作台测试和 1 个原生调试工作台测试。
5. [包内专项结果](控制联合仿真候选D验收数据/联合与专项.json)覆盖连续 RC、PI、PID、反馈改接、双实例、双相电路、外设延迟、丢弃与合并、整定和保护。18 个 LLC 和 9 个 PFC 工况批量运行，加上其他方式和参数的用例，31 次单跑与完整重放共核对 121,235 帧，逐帧摘要与 U7 一致。6 组扫频共 95,716 帧，与 U8 一致，含限幅和模式改变两类无效频点。不同死区的对照在第 1 帧定位到首个边沿时刻差异。
6. PFC 冷启动、暖态、故障每组 10,000 周期，完整输出文件与 C 的同名文件逐字节相同。故障有 6 个阻断周期。该专项只覆盖闭环软件部分。

## 控制与电路缓存、兼容性

控制缓存对小图、双实例、线性环和 128 块链分别核对 5 种策略。1,025 块与 257 任务超预算用例都在早期拒绝，仅分配 1 次、81 B。电路缓存覆盖 M2、M3、双实例、参数变化、反馈变化、改接、观测变更和保护。每种策略合计 13,208 帧。M2 禁用缓存时有 12,000 次 LU 分解，默认策略降至 178 次。详见[控制缓存](控制联合仿真候选D验收数据/控制缓存.json)和[电路缓存](控制联合仿真候选D验收数据/电路缓存.json)。

UC30 对照旧版 A、B、隐式周期 B、C，共 133 帧。工作台从两个入口分别打开旧工程、另存副本、完整重放并复查旧程序，保留旧工程与原记录。空白控制图导出模板、接入电路、回开和重放均通过。便携包检查覆盖布局、默认启动、控制模式、入口切换、统一工作台、C-Block、内置样例和 PWM 样例共 8 项。旧版兼容结论沿用已测的同目录单 PI 范围。

## 两项短作业的正式包复验

使用[三版本交错脚本](../tests/control/short_jobs/benchmark.py)。原始样本中的 `U0`、`C0`、`C1` 分别是 U0、冻结 C 和包内 D 的命令行与同版工作进程。各预热 1 次，再测 36 轮，六种执行顺序各 6 轮。全程从创建进程计至收齐输出并退出，含工作进程、仿真、记录和收尾。表中为中位数 / 最近秩 P95，单位 ms。百分比以未舍入中位数计算。

| 工况 | U0 | 冻结 C | 候选 D | D 相对 C | D 快于 C 的轮数 |
|---|---:|---:|---:|---:|---:|
| V06 闭环 Buck | 198.29 / 272.90 | 208.82 / 266.01 | **181.71 / 245.11** | −27.11 ms，−12.98% | 34 / 36 |
| 双速率工况 C | 82.45 / 108.81 | 91.06 / 121.41 | **79.83 / 107.07** | −11.23 ms，−12.33% | 36 / 36 |

- 同轮 D 减 C 的中位数分别为 −26.32 ms、−12.55 ms。P95 分别降低 20.90 ms、14.35 ms。D 相对同批 U0 全程中位数分别降低 8.36%、3.17%。命令行峰值工作集中位数从 8.72、7.85 MiB 降至 8.07、7.30 MiB。
- 两工况各 101 帧，合计核对 222 份记录，包含 6 次预热。另由 D 重放三个版本的首份计时记录，6 次均通过。V06 共 15 通道、646 条事件。同一时刻的多条事件顺序与 C 一致。双速率工况保留空事件流，快、慢输出均只在第 21 帧（200 µs）从 0 变为 1。14 项短作业核对器测试和 14 项便携记录核对器测试均通过。
- 两版独立计量程序共 148 份记录。V06 推进从 96.0022 ms 降至 81.9999 ms，双速率从 0.6667 ms 降至 0.5611 ms。**含初始化的首帧略慢**，分别从 0.9082 ms 升至 1.0746 ms、从 0.2857 ms 升至 0.2982 ms。此项优化前基准来自改动前的源码计量程序。完整轨迹摘要、接受步、重试、根、边沿、分解和 LU 命中次数与上轮优化记录一致。

[短作业汇总](控制联合仿真候选D验收数据/短作业汇总.json) · [命令行逐轮记录](控制联合仿真候选D验收数据/短作业全程.json) · [内核逐轮记录](控制联合仿真候选D验收数据/短作业内核.json)

## PFC 六档性能

使用 Windows 11 x64、AMD Ryzen 9 7940HS、16 个逻辑核，每份作业单线程，种子 0。160 Ω、50 kHz，每窗 10,000 拍，暖态另有 0.48 s 仿真预热。计时窗口、命令行全程及工作台全程为中位数 / P95，首步为中位数，均以 ms 计。峰值为工作集中位数，单位 MiB，工作台行分别列出命令行和宿主，不含浏览器子进程。

| 档位 | 计时窗口 | 首步 | 命令行全程 | 工作台全程 | 峰值工作集 |
|---|---:|---:|---:|---:|---:|
| 无输出，冷启动 | 22.55 / 26.00 | 0.01580 | 59.06 / 65.32 | — | 5.68 |
| 无输出，暖态 | 24.89 / 28.07 | 0.01085 | 123.17 / 130.09 | — | 5.71 |
| 完整记录，冷启动 | 168.56 / 187.15 | 0.01705 | 213.64 / 287.61 | — | 5.93 |
| 完整记录，暖态 | 180.56 / 193.13 | 0.01130 | 286.26 / 356.27 | — | 5.96 |
| 工作台，冷启动 | 169.31 / 366.55 | 0.01680 | 217.51 / 463.96 | 406.70 / 657.00 | 5.94 / 33.45 |
| 工作台，暖态 | 187.32 / 219.66 | 0.01210 | 308.24 / 364.21 | 529.25 / 639.90 | 5.99 / 37.41 |

- [120 个原始样本](控制联合仿真候选D验收数据/PFC六档.csv)与[历史 C 样本](控制联合仿真候选C性能样本.csv)逐项核对。冷启动、暖态分别有 413,518、422,080 个接受步，140、240 个根和 24,420、40,000 次换流。拒步为 0。冷、暖母线均值分别为 368.3315 V、399.9991 V，暖态 THD 为 6.80465%。80 份输出的帧摘要全部一致。取消用例保留 `cancelled`、D=S=0、记录未完成。
- 工作台全程从发起求解计至绘出 17 个通道，工作台已打开。冷、暖回读和绘制的中位数分别为 179.90 ms 和 195.35 ms。分位数分别统计，不能相加。与历史 C 相比，D 的暖态工作台中位耗时高 9.09%，冷启动工作台 P95 从 565.50 ms 升至 657.00 ms。两批日期不同，下文另列同机交错复测。

### 同批 C 与 D 工作台交错复测

为复查历史对照中的暖态差异，另用[交错脚本](../tests/control/short_jobs/display.py)复制两套已冻结程序，核对两套 SHA256 清单。沿用 UC29 的真实工作台脚本，每版每组各跑冷、暖态 5 次，顺序依次为 C→D、D→C、C→D、D→C。两版每种状态各有 20 次，合计 80 份，独立于上面的 120 份正式样本。每份绘出 10,000 帧和 17 个通道，全部帧摘要与相应的 U7 记录一致。

| 工况 | C 全程中位数 / P95 | D 全程中位数 / P95 | 全程中位数变化 | 计时窗口中位数，C → D | 写入记录中位数，C → D |
|---|---:|---:|---:|---:|---:|
| 冷启动 | 423.75 / 513.70 | 407.60 / 476.10 | −3.81% | 155.94 → 171.29 | 64.73 → 94.19 |
| 暖态 | 562.40 / 1,033.40 | 500.10 / 616.80 | −11.08% | 169.71 → 181.78 | 70.32 → 100.15 |

**仍有局部退化。** 同批暖态全程没有复现历史对照中的变慢，但冷、暖计时窗口分别增加约 15.35 ms、12.07 ms。其中写入记录分别增加约 29.46 ms、29.83 ms。逐行导出中位数从 47.13、50.90 ms 降至 36.04、38.00 ms，积分与寻根也下降。各环节中位数独立统计。C 的暖态 P95 和各组中位数波动较大，不能保证 D 在每轮都更快。

工作台全程和仿真时钟分别评价。记录开销增加没有改变模拟时间、事件顺序或落盘内容。本轮没有单独控制记录层编译参数，无法将差异归因于某一个编译选项。后续宜仅改变 `ddea-record` 的优化级别再作对照，继续保留原始帧摘要和损坏恢复校验。

[工作台交错原始样本](控制联合仿真候选D验收数据/工作台交错复测.json) · [分段计时](控制联合仿真候选D验收数据/工作台分段计时.json)

## 电路规模与资源边界

[Q17 规模工具](../tools/topology_scale.py)为每档启动独立计量进程。预热 1 次后测 20 次。运行含初始化、求解和帧序列化。首帧和禁缓存列为中位数，时间单位 ms。峰值为进程工作集。吞吐量是序列化字节数除以运行时间，不代表磁盘带宽。

| 工况 | 通道数 | 首帧 | 有缓存中位数 / P95 | 禁缓存中位数 | 峰值 MiB | 中位吞吐量 B/s |
|---|---:|---:|---:|---:|---:|---:|
| 10 级 | 52 | 1.23 | 1.63 / 2.46 | 4.12 | 6.64 | 1,632,778 |
| 100 级 | 502 | 51.84 | 113.87 / 121.43 | 1,238.88 | 16.41 | 159,963 |
| 8 路 PWM | 34 | 0.45 | 0.97 / 1.06 | 1.21 | 6.09 | 1,899,952 |

三种可执行工况的缓存开关前后原始记录字节一致。1,000 级预计 4,003 行、5,002 通道、3,076,609,728 B 工作区，20 次均在预算检查时以 `resource_limit` 拒绝。该档仅验证保护逻辑，未得到求解时间或数值结果。详见[规模汇总](控制联合仿真候选D验收数据/规模汇总.json)及同目录的四档样本。

## 复跑与回退

以下命令从仓库根目录的 PowerShell 运行。保留历史 U0、U7、U8、C 的输入、短作业优化前的内核计量程序以及候选 C 原件。Python 需能从 PATH 直接调用，打包使用 PowerShell 7。每一步都要求退出码为 0，失败时保留对应目录查首差。复跑时选新目录，不覆盖已冻结的 D。

```powershell
$env:PYTHONUTF8 = '1'
$env:CARGO_NET_OFFLINE = 'true'
$env:CARGO_TARGET_DIR = (Resolve-Path target/control-unified).Path
$c = 'target/acceptance/control-U9-candidate-C-279289296'
$d = 'target/acceptance/control-U9-candidate-D-' + [guid]::NewGuid().ToString('N').Substring(0,8)
pnpm -r --if-present typecheck
pnpm -r --if-present build
pnpm -r --if-present test
cargo fmt --all --check
cargo clippy --workspace --all-targets --release --locked -- -D warnings
python -B -X utf8 tools/verify_g2.py
```

用本轮 G2 输出的实际目录设置 `$g`。下方以本机已通过的批次为例，工作区程序的摘要须与其一致。普通 G2 已执行两次 `cargo build --workspace --release --locked` 及一次 `cargo test --release --locked --workspace -- --show-output`。

```powershell
$g = 'target/acceptance/g2-_8xqbeed'
python -B -X utf8 packaging/build_control_candidate.py --g2 $g --target-dir target/control-unified --out $d
$app = (Resolve-Path "$d/packages/DDEAsim-win-x64").Path
$sha = (Get-Content "$d/packages/freeze.json" -Raw -Encoding utf8 | ConvertFrom-Json).sha256
python -B -X utf8 -I tests/control/short_jobs/compare_packages.py --bundle "$app" --sha256 $sha
python -B -X utf8 -I tests/control/short_jobs/package_cases.py --candidate "$d" --out "$d/cases" `
  --u7 target/acceptance/control-U7-ffvxacaq --u8 target/acceptance/control-U8-fxh_v4bi
python -B -X utf8 -I tests/control/continuity/verify.py --package "$d/packages" --sha256 $sha
python -B -X utf8 tests/control/standalone/bench.py uc09 --package $app --sha256 $sha
python -B -X utf8 tests/control/standalone/bench.py uc13 --package $app --sha256 $sha
```

对新生成的 UC18 目录执行 `tests/control/continuity/event_jump.py`，传入该目录、`--sha256 $sha` 和新的 `--out` 文件。A4 宿主指向 `$d/frozen/release/desktop_host.exe`，原生工作台与拓扑用例指向包根的 `DDEAsim.exe` 和包内 `ui`。闭环专项 `tools/verify_g3.py --pfc-only` 使用 `$d/frozen` 作为独立进程的 `CARGO_TARGET_DIR`。离线双入口依次调用 [ZIP 检查](../tools/control_portable_check.py)、[工作台采集](../tests/control/portable/workbench.py)和[记录比对](../tools/control_portable_compare.py)。

完成其他构建和测试后，在普通工作区的构建目录上执行 U9。每组性能计时顺序执行，避免同时跑其他构建。

```powershell
python -B -X utf8 tools/verify_control_candidate.py --bundle "$app" --g2 $g --artifacts "$d/artifacts" `
  --target-dir target/control-unified --u0 target/u0-clean-f4a9/src/target/acceptance/control-U0-kulvm9b8 `
  --old-cli target/u0-clean-f4a9/src/target/control-unified/release/ddea.exe --u7 target/acceptance/control-U7-ffvxacaq
python -I -B -X utf8 tests/control/short_jobs/display.py --old "$c/packages/DDEAsim-win-x64" --new "$app" --reference target/acceptance/control-U7-ffvxacaq --out "$d/display-pair"
python -B -X utf8 -I tests/control/short_jobs/test_equivalence.py -v
python -B -X utf8 -I tests/control/short_jobs/benchmark.py `
  --old "target/u0-clean-f4a9/src/target/control-unified/release/ddea.exe" `
  --frozen "$c/packages/DDEAsim-win-x64/runtime/ddea.exe" `
  --optimized "$app/runtime/ddea.exe" `
  --baseline-meter "target/acceptance/short-C-14aedc99/compact/control_baseline.exe" `
  --optimized-meter "$d/optimized/release/examples/control_baseline.exe" `
  --anchor "target/acceptance/control-U9-da_nph83" `
  --sha256 02a20aca3012c15e6d04dea4f6ecdc49a5659d9601eb1c327f0e4bf122a41cf3 --rounds 36
$env:CARGO_TARGET_DIR = (Resolve-Path "$d/optimized").Path
python -B -X utf8 tools/topology_scale.py "$d/scale"
$env:CARGO_TARGET_DIR = (Resolve-Path target/control-unified).Path
```

回退时继续选用冻结 C 的独立目录及同版工作进程，按原索引核对 ZIP 和清单。不要将 D 的个别文件混入 C。复验不涉及安装、用户工程迁移、信任授权持久化或默认入口切换。
