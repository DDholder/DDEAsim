# DDEAsim · G2 联调准备

当前工作区在 G1 Rust 基线 `2470dae` 上合入 N3、C3、P3、A3。[G2 交接清单](docs/G2-prep.md)列出各线提交、双入口示例、回归结果和 V06–V08 待验项。**合并完成不代表 G2 联合验收通过。**

原生实现使用 Rust 2024 和 Cargo，不需要先构建或安装 C++ 版。`ui/` 使用 React / TypeScript 和 WebView2 协议。C 仍是固件边界；构建脚本只编译仓库内锁定的 G1 固件，不从工程读取可执行路径。

## 首次构建

目标为 **Windows x64 MSVC**。本机验证使用 Rust 1.96、VS 2022 C++ 桌面工具链（提供 C 编译器和链接器）、Node.js 24、pnpm 12、WebView2 Runtime。Python 3.10+ 和 CMake 3.24+ 用于复跑既有黑盒测试，CMake 不参与 Rust 产品构建。以下 PowerShell 命令均在本工作树根目录执行。

```powershell
pnpm install --frozen-lockfile
pnpm -r --if-present build
cargo build --release --workspace --locked
```

只运行仿真、不构建桌面与分析工具：`cargo build --release --locked -p ddea-cli`。请一起保留同目录的 `ddea.exe`、`ddea_worker.exe` 和 `ddea_g1_firmware.dll`。只执行 `cargo run --bin ddea` 不会替你构建工作进程。若部署文件丢失，重新执行构建命令即可，不要混用不同构建的固件与工作进程。

## 运行一个 20 ms 闭环并查看波形

```powershell
$bin = './target/release'
$project = 'tests/g1/acceptance/buck.ddec'
$out = "target/pi-$([guid]::NewGuid().ToString('N'))"
& "$bin/ddea.exe" validate $project
& "$bin/ddea.exe" run $project --out $out
& "$bin/ddea.exe" replay $out --out "$out-replayed"
& "$bin/ddea_diff.exe" $out "$out-replayed" --check-metrics --json
& "$bin/desktop_host.exe" --ui-dir ui/packages/workbench/dist --run-dir $out
```

`validate` 只读校验；`run` 将锁定的输入交给独立工作进程。`--out` 必须是新目录，父目录须存在。`replay` 重新验证冻结输入、依赖和授权，不覆盖原记录；`recover` 只报告从起点可核验的连续前缀 D，不续算。不要修改重放依赖的模型文件，**包括换行符**：资源按原始字节校验。相同内容但 LF/CRLF 不同的模型卡会得到不同摘要。

## 验证

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --release --locked -- -D warnings
cargo test --release --workspace --locked
pnpm -r --if-present typecheck
pnpm -r --if-present test
python -B tools/verify_rust.py
python -B crates/desktop/tests/webview2_a3.py -v
```

`verify_rust.py` 复用原版命令行、旧记录、独立复算和 [G1 联合验收脚本](tests/g1/acceptance/joint.py)，并运行真实 WebView2 共享内存冒烟。每次在 `target/acceptance/` 下新建证据目录。`--suite cli` 和 `--suite joint` 可分开定位故障；`--headless` 跳过该脚本的桌面测试，不能替代全量验收。最后一条命令单独检查 A3 双入口、授权、断点与恢复。

需要单独导出控制前联调门极和采样向量时，设置 `DDEA_G1_TRACE_DIR` 为尚不存在的绝对目录，再运行 `cargo test -p ddea-g1 --release --test ideal hardware_feedback_rejection_and_uncached_gate_only_replay`。此夹具使用理想开关，不能替代正式的五模式验收。

已有 C++ 版时，可额外做五模式跨实现验证（路径按实际构建目录调整）：

```powershell
python -B tools/verify_rust.py --cpp-cli ../DDEAsim-g1/build/verify/libs/platform/ddea.exe
```

`report.json` 来自原版联合验收。`cross-check.json` 仅在指定 `--cpp-cli` 且跨版验证成功时生成。后者比较相同输入下的摘要、寄存器、事件、全部时间点和门极，对每个模式逐字节检查 32 个波形块、32 个索引、事件和指标，再做两个方向的重放。作业 ID、进程号和所在目录不应相同，不直接对比整份清单。若要验证用原始元数据重建清单，提供完整 C++ 记录后运行：

```powershell
$env:DDEA_CPP_RECORD = 'D:\path\to\cpp-run'
cargo test --release --locked -p ddea-record --test interop -- --include-ignored
```

## G1 原始基线验收结果（2470dae）

2026-12-24，`x86_64-pc-windows-msvc`，Release。固定工况为 24 V 输入、100 kHz 开关、100 ns 时基，5 ms 时负载由 12 Ω 变为 6 Ω。五种模式均跑满 20 ms，`S=D=2001`。下表按实际产生相同结果的模式合并，单位 V。

| 模式 | 峰值 | 末 1 ms 均值 | 全程 RMS |
|---|---:|---:|---:|
| `open` | 12.211554 | 11.630499 | 11.631084 |
| `pi`、`native` | 12.318819 | 12.023896 | 11.927689 |
| `hardware`、`native-hardware` | 12.312894 | 12.045701 | 11.928599 |

- 格式及严格 Clippy 检查通过。Rust 测试 124 项通过（含显式启用的旧记录互操作及文档测试），另有独立进程与 MSVC 受控加载测试；前端 9 项通过。
- 与 `4a5e647` 的 Windows Release 版对照，五组各 200001 点的电压、电流最大差值及所有提交帧占空比最大差值均为 0。330 个数据文件逐字节一致，双向重放成功。此结果只适用于所测工况与构建，不承诺跨架构的浮点位级一致或诊断文案逐字相同。
- 复用原版独立分段解析参考、缩小步长、拒步、缓存开关、队列背压和故障恢复检查。WebView2 完整记录渲染 7 通道、608007 个原始样本；删除第二块索引后只显示截至 `D=64` 的前缀，拒绝重放。命名共享内存另用独立生产者测试，不代表桌面实时接管求解器。

性能对照见 [G1 C++ 与 Rust 实测](docs/G1-performance.md)，包含求解、完整仿真、峰值提交内存、构建及[复跑方法](tools/perf/README.md)。

## 模块边界

| Rust 包 | 职责 |
|---|---|
| [ddea-project](crates/project) | JSON 解析、校验、跨工程引用、参数覆盖、实例计划与冻结快照 |
| [ddea-kernel](crates/kernel) | 电路编译、TR-BDF2、开关换流、磁耦合、分段电荷、PFM 与半桥 LLC |
| [ddea-control](crates/control) | 连续与离散控制、ADC / ISR / PWM、C ABI、多速率调度、Bode 与整定 |
| [ddea-g1](crates/g1) | Buck 工况与提交边界；`g1_variants` 仅供扰动、细化和背压验证 |
| [ddea-runtime](crates/runtime) | 进程通道、命令序号、作业状态、授权和受控原生测试 |
| [ddea-record](crates/record) | 有界异步记录、正式发布、记录校验、连续前缀恢复、内置工作负载准入 |
| [ddea-cli](crates/cli) | `ddea` 宿主、只读 `tune`、实例采样、`ddea_worker` 与测试用 `app_snapshot_seed` |
| [ddea-app](crates/app) | 工程树、调参、暂停预览、示波器包络、指标、导出与 `ddea_diff` |
| [ddea-desktop](crates/desktop) | `desktop_host`，双编辑器入口、工程操作、作业控制与 WebView2 共享缓冲区桥接 |

Web 工作区：[画布与连线](ui/packages/canvas) · [示波器](ui/packages/scope) · [双编辑器工作台](ui/packages/workbench)。

旧 C++ / CMake 源码保留用于对照，不作为 Cargo 的求解后端。原 [G1 说明](docs/G1.md) 中的 CMake 命令和结果属于旧版。固定 Buck 工况、验收阈值和[产品范围](docs/README.md)不因语言迁移而改变；本阶段不提供任意 DLL 沙箱或生产安装包。
