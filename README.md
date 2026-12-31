# DDEAsim · G3 首轮联调版

**DDEAsim 是一个软件，电路和控制算法是同一工作台里的两个功能组件。** 在装有 WebView2 Runtime 的 Windows x64 上，将 `DDEAsim-win-x64.zip` 完整解压到可写目录，双击根目录的 `DDEAsim.exe`。请保留随包的界面资源、示例和 `runtime/`，不要只复制主程序。

1. 默认打开空白电路。用元件库搭建回路，接上参考地。将信号输出接到示波器输入端。要从电气导线取样，连接导线与示波器，选择测量类型后点「插表并接线」。可按[通用电路示例](docs/求解器拓扑编译层重构实施记录.md)搭建分压电路。
2. 选择「仿真设置」配置时间、采样和驱动，点「运行」执行通用 **L1**。如有断线或参数错误，可从编译诊断定位。电路图和控制图可在同一工作台内切换。
3. 需要闭环示例时，打开包内 `fixtures/a3/v06_buck_coupled/buck_coupled.ddec`。按电压表、PI 实例、PWM 和开关之间的实际接线编辑。双击实例可查看控制子工程。首次保存转换后的电路会另存副本，请保留配套子工程与模型。

在电路图或控制图中单选元件，拖动四角调整宽高，按住 Shift 拖动可等比缩放。按 Esc 取消本次调整。尺寸随工程保存，不影响仿真参数。

### 示波器、测量和飞线

- 在「测量」或示波器属性里设置输入端口数，默认 4 路，可选 1 至 256 路。缩减端口时先核对要断开的接线，确认后可一次撤销。空端口保留编号。
- 同一路信号可以分支接到多台示波器。运行时按接线记录，同源通道复用采样结果。双击任意示波器打开独立窗口，点击「停靠到画布下方」放回工作台。例如，A 只接电压，B 接电压和电流，单看 B 的电流不会改变 A。
- 滚轮在纵轴上只调幅值，在时间轴上只调时间，在绘图区同时调整。分轨时只改变指针所在轨道的幅值范围。平移波形或缩放时间后，当前窗口停在选定时段，采样继续。点击「跟随最新」保留窗口宽度并回到最新时刻，点击「重置缩放」恢复全程和自动量程。
- 元件属性里可以展开求解器已有的测量输出。电压表并联，正端电压减负端电压。电流表串联，从正端流向负端为正。选中分叉导线时要指定被测支路。功率表和能量表可选择支路及正方向，数值输出接到示波器后分别测量瞬时功率和累计能量。
- 在「飞线与端口」中放置一个「对内发送」和一个或多个同名「对内接收」，即可传递数值信号。同一子图内的同名「对内电气标签」连通电气节点。信号和电气标签彼此独立，不同子图实例也彼此独立。
- 跨层连接使用「对外信号输入」「对外信号输出」或「对外电气标签」。保存子图后，在上级工程引用该模板，按实例端口接线。要继续跨一层，可在上级再放置对外标签。

控制算法与电路联合执行已提供内部候选。旧工程继续按原版本运行。可在工作台预览受支持的单 PI Buck 升级副本，另存整套工程后运行。详见[实施与验收记录](docs/控制算法仿真引擎统一与电路联合执行重构实施记录.md)和[候选交接单](docs/控制联合仿真候选交接.md)。

### 通用 L1 的工程模型与损耗

双击元件，在「L1 元件模型」中选择「工程模型」，填写参数后点「应用」。旧工程保持理想模型。切回理想模型并应用会清除该元件的工程参数，可撤销恢复。

| 元件 | 工程参数 | 计算方式 |
| --- | --- | --- |
| 电感 | 直流内阻 DCR（Ω） | 电阻与绕组串联，铜损为 I² × DCR。50 mΩ 填 0.05 |
| 电容 | ESR（Ω）、ESL（H）、漏电阻（Ω） | ESR 和 ESL 串在外侧，漏电阻与理想电容并联。10 nH 填 1e-8，漏电阻留空表示开路 |
| 电压源 | 电源内阻（Ω） | 内阻与理想电压源串联。设定电压为内部电动势，端电压随电流变化 |
| IGBT | 饱和压降（V）、导通电阻（Ω） | 导通时 VCE = Vsat + Ron × IC，保留门极阈值和反向阻断。Vsat 为直线截距，避免重复计入额定电流下的电阻压降 |

串联参数和饱和压降默认均为 0。采用「储能初值」时，电容初始电压加在理想电容上，ESL 初始电流为 0 A。电流表读取含漏电的端口总电流。L0 仍按理想 Buck 推导，含工程模型的电路请使用通用 L1。

**查看结果**　在电路中放置「整机分析」元件后运行，展开「损耗与效率」查看输入、负载、损耗和效率。删除该元件即可停用整机统计。需要查看单条支路的波形时，请将功率表或能量表接到示波器。累计能量按实际积分子步分段计算，平均功率为累计能量除以仿真时长。

**效率口径**　普通电阻与可变电阻默认都算输出负载。导线电阻、采样电阻等请将「功率统计用途」改为「内部损耗」。整机效率等于负载消耗的能量除以所有独立源及受控源的净供电能量，电压源按内阻前计量。无负载或净输入不为正时不显示效率。初始储能释放可能使短时间内的效率超过 100%。统计只包含已建模的耗散，未计入磁芯损耗、开关过渡损耗和控制信号驱动功耗。

例如，12 V 电源设置 1 Ω 内阻，再串联 1 Ω 内部损耗电阻和 4 Ω 输出负载。稳态电流应为 2 A，输入 24 W，负载 16 W，合计损耗 8 W，效率 66.67%。

### 分析与示例

**L0** 根据当前 Buck 电路的电源、电感、电容、初始电压、阶跃前负载与时钟计算理想 CCM 功率级波特图（占空比到输出电压，不含 PI）。**L2** 在「模型与短窗」设置 P4 器件卡和时间范围；不必更改 `ctrl_pi` 的实例保真度。按[便携版说明](packaging/使用说明.txt)配置已核验的 ngspice 库，保存模型并确认可信后授予原生信任，点「运行 L2」。

- **V2 小信号分析**在「扫频」页选独立电压源或电流源、工作点、频率和已记录的电压或电流。内核用无扰动、全幅和半幅三条轨迹复核结果。失效点保留诊断并断开曲线。见 [K5 用法与对照](docs/仿真内核K5通用小信号分析与L2联合仿真.md)。
- **开环短窗**支持标准 G1 固定时钟记录和 V2 单高侧 Buck。V2 从 1 起按提交号选取预运行和观察边界，按器件实际门极沿的连续时刻驱动 ngspice，执行开环重放（不向 L1 反馈）。预运行及短窗不能跨越负载阶跃。
- **独立双脉冲**：直接运行卡中定义的测试电路。两种模式的默认型号都是 TI CSD18543Q3A，另需按说明用 `configure_ti.ps1` 配置 [SLPM286 原件](https://www.ti.com/lit/zip/slpm286)。原厂模型经 ngspice 适配、未经同板校准；缺件不回落。可显式指定 `fixtures/p4/double.json` 使用旧演示卡。新记录保存在工程的 `.ddea_runs` 下，内含转换网表，请勿随工程再分发。
- **换流条件**：慢驱动（47 Ω、1 nH）与原参数对照（5 Ω、5 nH）是两种假设。Vsw 为直接采集的开关节点对地电压；不能用高侧 Vds 峰值替代。见[器件台架和开通沿复核](docs/TI-L2.md)，特别注意 Crss 偏差及对管过压提示。

`ddea g3-pfc` 已接通四路实际门极与 PFC 双环。桌面支持读取平台求解的批次、双脉冲、开环短窗和控制侧扫频记录。见 [G3 联调与复现](docs/G3.md)及[四线合并基线](docs/G3-prep.md)。**尚未通过 G3 工程验收**。

从电路或控制入口打开同一组合 Buck，在桌面完成 L0 整定并将 PI 参数应用到 L1 开关闭环；也可以运行变频半桥 LLC 扫描，在示波器查看实际装载的门极和开通前电压。见 [G2 示例与验收范围](docs/G2.md)及[合并历史](docs/G2-prep.md)。LLC 使用合成模型，不是样机校准结果。

原生实现使用 Rust 2024 和 Cargo。`ui/` 使用 React / TypeScript 和 WebView2 协议。C 仍是固件边界；[构建脚本](crates/control/build.rs)只编译仓库内锁定的 [G1 固件](crates/control/firmware)，不从工程读取可执行路径。

## 首次构建

目标为 **Windows x64 MSVC**。本机验证使用 Rust 1.96、VS 2022 C++ 桌面工具链（提供 C 编译器和链接器）、Node.js 24、pnpm 12、WebView2 Runtime。Python 3.10+ 和 CMake 3.24+ 用于复跑既有黑盒测试，CMake 不参与 Rust 产品构建。以下 PowerShell 命令均在本工作树根目录执行。

```powershell
pnpm install --frozen-lockfile
pnpm -r --if-present build
cargo build --release --workspace --locked
```

只运行仿真、不构建桌面与分析工具：`cargo build --release --locked -p ddea-cli`。请一起保留同目录的 `ddea.exe`、`ddea_worker.exe`、`ddea_spice.exe` 和 `ddea_g1_firmware.dll`。器件求解另需[核验并授权外部库](docs/P4-dependencies.md)。只执行 `cargo run --bin ddea` 不会替你构建工作进程。若部署文件丢失，重新执行构建命令即可，不要混用不同构建的固件与工作进程。

## 发布 Windows 便携包

在仓库根目录执行 `./packaging/build_bundles.ps1` 即可构建并更新 [Release](Release/) 中的唯一一份正式便携包。如果刚刚完成上述前端和原生构建，可加 `-SkipBuild` 直接打包现有程序。

| 文件 | 用途 |
| --- | --- |
| [Release/DDEAsim-win-x64/DDEAsim.exe](Release/DDEAsim-win-x64/DDEAsim.exe) | 直接启动最新版 |
| [Release/DDEAsim-win-x64.zip](Release/DDEAsim-win-x64.zip) | 分发完整便携包 |
| [Release/SHA256SUMS.txt](Release/SHA256SUMS.txt) | 核对 ZIP 的 SHA-256 |

每次发布先在临时目录打包、解压检查，再逐文件核对并替换 `Release`。校验失败时保留上一版。替换时只清理可与旧包核对的文件，另存的工程、修改过的示例和仿真记录会移至 `本地数据/发布前-时间戳/`。请把日常工程保存在发布目录以外，更新前退出运行中的工作台。

执行 `python -B -X utf8 packaging/verify_bundles.py -v` 可从最新 ZIP 解压验证。冻结候选或做隔离验收时，分别用 `-OutDir` 和 `--output-dir` 指定同一独立目录。该模式不替换正式包，也不覆盖已有验收包。

## 试用组合工程与 LLC

以下命令复制样例后再打开，避免编辑和保存改动仓库原件。将 `buck_control_entry.ddea` 换成 `buck_circuit_entry.ddec` 可从电路入口打开同一实验。使用 **波特图整定 → Buck L0 平均模型 + PI → 分析波特图与环路 → 应用 PI 到 L1** 将当前分析结果写到实例覆盖，再点运行。

```powershell
$bin = './target/release'
$case = 'target/buck-' + [guid]::NewGuid().ToString('N')
Copy-Item -Recurse tests/app/fixtures/a3/v06_buck_coupled $case
& "$bin/desktop_host.exe" --ui-dir ui/packages/workbench/dist --project "$case/buck_control_entry.ddea"

# PowerShell 7：扫描结果本身可直接打开，不需要转成静态图片。
& "$bin/ddea_llc.exe" > "$case/llc.json"
if ($LASTEXITCODE -ne 0) { throw 'LLC scan failed' }
& "$bin/desktop_host.exe" --ui-dir ui/packages/workbench/dist --fixture "$case/llc.json"
```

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
pnpm -r --if-present typecheck
pnpm -r --if-present test
python -B tools/verify_g2.py
```

[G2 联合入口](tools/verify_g2.py)执行 Cargo Release 构建、双入口运行与重放、V07 数值核验、V08 扫描及示波器渲染、两套 WebView2 联调、G1 全回归和 Rust 工作区测试。首次构建请先按上文生成 Web 产物。`--cpp-cli` 可选，指定后增加原版对照并启用旧记录互操作测试。每次在 `target/acceptance/g2-*/report.json` 保留命令、实测和关联证据；只有 `ok=true` 才通过。

其中 [verify_rust.py](tools/verify_rust.py) 复用原版命令行、旧记录、独立复算和 [G1 联合验收脚本](tests/g1/acceptance/joint.py)，并运行真实 WebView2 共享内存冒烟。每次在 `target/acceptance/` 下新建证据目录。`--suite cli` 和 `--suite joint` 可分开定位故障；`--headless` 跳过该脚本的桌面测试，不能替代全量验收。

需要单独导出控制前联调门极和采样向量时，设置 `DDEA_G1_TRACE_DIR` 为尚不存在的绝对目录，再运行 `cargo test -p ddea-g1 --release --test ideal hardware_feedback_rejection_and_uncached_gate_only_replay`。此夹具使用理想开关，不能替代正式的五模式验收。

主线不再包含旧 C++ 实现。需要五模式跨实现验证时，使用独立的 [G1 历史工作树](docs/G1.md)（`4a5e647`）构建旧版，再回到主线执行（路径按实际构建目录调整）：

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

性能对照见 [G1 C++ 与 Rust 实测](docs/G1-performance.md)，包含求解、完整仿真、峰值提交内存、构建及[历史基准复跑方法](docs/G1-benchmark.md)。

## 模块边界

| Rust 包 | 职责 |
|---|---|
| [ddea-project](crates/project) | JSON 解析、校验、跨工程引用、参数覆盖、实例计划与冻结快照 |
| [ddea-kernel](crates/kernel) | 电路编译、TR-BDF2、开关换流、磁耦合、分段电荷、PFM、半桥 LLC 与固定门极 PFC |
| [ddea-control](crates/control) | 连续与离散控制、ADC / ISR / PWM、C ABI、多速率调度、整定、PFC 双环、锁相与扫频 |
| [ddea-g1](crates/g1) | 组合 Buck 闭环与提交边界、连续控制块接入电路矩阵；`g1_variants` 仅供扰动、细化和背压验证 |
| [ddea-runtime](crates/runtime) | 进程通道、命令序号、作业状态、授权、器件模型、开环短窗与批量调度 |
| [ddea-record](crates/record) | 有界异步记录、正式发布、记录校验、连续前缀恢复、内置工作负载准入 |
| [ddea-cli](crates/cli) | `ddea` 宿主、整定、控制回放、扫频、器件与批量入口，`ddea_worker`、`ddea_spice`、`ddea_llc` 与测试用 `app_snapshot_seed` |
| [ddea-app](crates/app) | 工程树、调参、暂停预览、示波器包络、模型差异、批量分析、扫频叠图、报告与 `ddea_diff` |
| [ddea-desktop](crates/desktop) | `desktop_host` 统一工作台宿主、工程操作、作业控制、WebView2 桥接及 `ddea_cblock_runner` |

Web 工作区：[画布与连线](ui/packages/canvas) · [示波器](ui/packages/scope) · [统一工作台](ui/packages/workbench)。

旧版固定工况保留作数值回归。通用 L1 的支持范围见[能力目录](tests/topology/capabilities.json)。本阶段不提供任意 DLL 沙箱或生产安装包。
