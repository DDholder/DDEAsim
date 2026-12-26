# PCB 仿真实施记录与验收证据

本页跟踪 [实施计划](PCB%20仿真总体设计与实施计划.md#roadmap) 的软件检查与实测缺项。开发分支为 `feat/pcb-simulation`，阶段提交 `a77820e`。演示使用 [EKA 双相 Buck](PCB%20仿真公开基准与数据对照.md#demo) 原件。以下数字是给定配置的复算结果，不能作为硬件精度声明。

## 验收入口

Windows x64 便携包解压到独立可写目录，保留 `runtime`、`ui` 和 `fixtures`。运行 `DDEAsim.exe`。桌面需 WebView2 Runtime。点击「电路」打开 `fixtures/pcb/studies/eka-buck.ddec`，再从「PCB 仿真」打开 EKA。首次浏览宜选带 `-quick` 的工况，完整三档提取及热循环单独执行。分步过程见[操作说明](../tests/pcb/离线演示.md)。

| 检查对象 | 本轮检查和判读 |
|---|---|
| 五版衔接 | 同一 EKA 修订的 20 个工况独立运行两次，40 个运行编号互异，168 个数值项两轮最大绝对差为 0。每轮 8 组 A/B 对照，另有参考面、检波器、RBW 不一致的 3 组禁止排序反例。便携包在仅保留 Windows 系统目录的 PATH 下重开这两轮记录 |
| 原理图和铜板 | 双相开环电路与 15 个位号双向定位。铜层、分支、焊盘和回流按板上原始对象复核。整套原理图保留 KiCad 源文件，DDEAsim 画布使用手工等效的功率级 |
| 直流、稳态、瞬态 | 六组直流路径，铜损传给稳态，热循环断点恢复。使用 300 s 反馈终态时，铜面积加权均温为 35.32186 ℃，J4 最差裕量从冷态 −13.63275 变为 −13.63739 dB，阶跃跌落从约 38.745 变为 38.910 mV |
| 电路和寄生 | 4.5 µs 短窗以已提交边沿驱动，Vds 峰约 40.485 V。另用通用 L1 和原 G1 实跑桌面短窗。缺少唯一初态映射时，不用假定母线或电流代替通用记录的读数 |
| 电源与传导 | [15 组独立试片](../tests/pcb/pi-emi/README.md)覆盖三档扫频、公开元件的 98 个留出点和同步双线合成信号。双相 L1 激励每相约 1 A，延拓后 51,200 点，正线峰由 5.25 MHz 的 69.9514 dBµV 变为 1.755 MHz 的 69.4681 dBµV。下文另有默认 8 A 工况，不能混用 |
| 原始数据 | 29 个文件含本机留存的 TI 原件已校验。16 项实测流程自测覆盖空表、测点预算、原件变化、参考面及波形对齐。合成数据仅用于测试门禁 |

回退时先关闭工作台，将原始工程、分析配置及完整记录目录单独保留。直接启动上一个独立解压目录中的程序，复开原有电路与控制工程。旧版不识别的 PCB 记录保留原样，使用生成该记录的版本复核。切勿混用两个版本的运行时。

## 重现方法

在仓库根目录运行 PowerShell。选择未占用的输出目录。命令行与桌面均由运行时冻结版图、端口和分析设置。

```powershell
cargo build --release --locked -p ddea-cli --bin ddea
$exe = ".\target\release\ddea.exe"
& $exe pcb preview eka
& $exe pcb run eka --out dc-a
& $exe pcb plan eka --preset thermal
& $exe pcb analyze eka --preset thermal --copper dc-a --out steady
& $exe pcb verify steady
& $exe pcb analyze steady/study.json --settings steady/experiment.json --copper dc-a --out steady-repeated
```

`eka` 默认选用 `t04-gnd-a`。更换为 `tests/pcb/studies/t04-l101-a.json` 等可选择其他端口。铜损必须来自同一冻结配置的已收敛运行。不同的 1 A 试验不能直接叠加。各实验目录下的 `manifest.json` 保存运行编号、输入摘要、指标和文件摘要，`report.md` 链接原始数据，`experiment.json` 可复算。取消或失败记录不能用于下游分析。

## 当前可复核的结果

| 计划项 | 对照输入和方法 | 已观测结果与边界 |
|---|---|---|
| T04 直流 | 地回路 1 A、20 ℃，默认孔铜 20 µm，B 版仅指定孔为 10 µm | 端压降从 0.348455304 变到 0.348566369 mV，约 0.111 µV 的差值未分辨。不得据此作优劣排序 |
| T08–T11 热 | NAFEMS 独立基准及 EKA 三档稳态，地回路铜损 0.348455 mW，演示器件损耗 2.92 W | T4 参考点约 18.25462 ℃。EKA 末档约 67.65 ℃，两细档差约 0.482 K。器件损耗和散热边界为假设 |
| T12–T15 寄生 | 原版与 C103 横移 −1 mm 的派生版分别提取，另核对独立试片 | 原版回路 3.86793 nH、1.98620 mΩ，派生版 4.31750 nH、2.18779 mΩ。FastHenry 方环对照约 1.72% 偏差 |
| T16–T19 热循环 | NAFEMS T3 及双相电热模型，300 s、仅器件热源 | T3 在 32 s 为 36.5857 ℃。EKA 测试输入 487.812362 J，储热 220.996417 J，散热 266.815945 J。更换热源或附加铜损后须重新计算 |
| T20–T23 输出 | `pdn` 与 `pdn-removed`，J4.2 相对 J4.1，2 A、50 mV，C106 端口及参考地保持一致 | 原版最差裕量 −13.63275 dB，去掉 C106 后 −13.64354 dB，均在 10 MHz。两组均无满足全部条件的候选。原版峰值跌落约 38.745 mV，时频最大差约 12.71 µV |
| T22–T23 输入 | `emi` 与 `emi-filtered` 使用相同的演示激励、LISN 和接收机 | 正线最高读数从 4.5 MHz 的 87.966 dBµV 移至 1.995 MHz 的 81.435 dBµV。不同频点的峰值之差不能作为同频插入损耗。滤波器直流压降 48 mV，尚无环路稳定性背书 |

上述工况的实测边界见 [补测清单](PCB%20仿真公开基准与数据对照.md#measurements)。V17 尚缺板厂工艺证明，G3 与累计发布保持未通过。V18、V28、V40、V50、V62 分别记录铜段四线、稳态温度、双脉冲、热循环、阻抗与传导实测。缺失原始数据时一律保留待验证。EKA 整机负载表仅用于 T06。

## 演示入口与取证

从「电路」打开 [双相等效原理图](../tests/pcb/studies/eka-buck.ddec)，运行 80 µs。前 800 帧均值为 11.9982 V，L101、L201 分别为 0.9929 A、0.9925 A，四路门极互补，两相间隔 2 µs。该开环模型按原图手工等效，直接查阅整套 KiCad 图纸时请使用 [分图与原件](../tests/pcb/studies/eka-buck.md)。桌面支持 15 个唯一位号的双向定位，包括从 Q101 焊盘跳转至电路，再从电路的 L201 返回 PCB。

在工作台进入 **PCB 仿真**，打开 EKA 演示。依次选取下表的工况，记录每次生成的运行编号。要复核单一变量，保留 A 版再运行 B 版。界面与命令行均使用同一运行时。热场、阻抗、频谱和开关波形可回看历史记录，记录的输入和源板均保存在对应运行目录内。

| 任务组 | 入口或工况 | 验收时重点查看 |
|---|---|---|
| W01–W12 | 六组 T04 端口配置及 [V15 脚本](../tests/pcb/coupons/v15.py) | 固定测点、层、供回路径和过孔分流。相同配置可重放，截断、换板、未收敛和取消均不得覆盖上次结果 |
| W13–W22 | `thermal`，可关联已收敛的 `--copper` | 逐层热场、器件、源映射、能量残差和末档差。仅改变上表面对流换热系数，其余输入保持一致 |
| W23–W30 | `parasitics` / `relocated`、`dpt` / `dpt-relocated` | C103 位移、物理端口、无源性、留出误差、网表及三组 Vds、Vgs、Ids、Vsw。各工况加 `-quick` 可复用实际提取的冻结结果。更改板、提取参数或模型摘要后必须重新提取 |
| W31–W34 | `buck` / `closed-loop`、`--l1` 及 `--window` | 双相时序、原始采样电位、地偏移、量化码和下一拍影子装载。通用短窗固定显示 **开环重放（不向 L1 反馈）**，旧 G1 提取器仍独立工作 |
| W35–W44 | `transient` / `feedback`、`--stop-s` 和 `--resume` | 同一负载曲线下复查拒步、提交序号、热时间常数和越限时长。暂停结果仅供续算，不能代替完整周期 |
| W45–W50 | `pdn` / `pdn-removed`，或各加 `-quick` | 复阻抗、支路电流、反谐振、失配、候选成本与时域阶跃。仅更改 C106 时比较两版。同板热态可由 `--temperature-from` 冻结 |
| W51–W56 | `emi` / `emi-filtered`，另可用 `--source-from` | 双线同步波形、FFT 预览、接收机读数、正负线及共模差模分段峰值。固定校准面、检波器和 RBW。缺少共模回路时仅允许差模分析 |

[离线演示脚本](../tests/pcb/offline_demo.py) 一次执行 20 个工况和 8 组对照，分别在首次和复算目录保留清单，再生成演示报告。脚本需要 Python，桌面各工况本身无需 Python。运行前确认输出路径未占用并留出空间，三组双脉冲原始波形单次 JSON 约 100 MiB。

```powershell
python -B -X utf8 tests/pcb/verify.py
python -B -X utf8 tests/pcb/offline_demo.py --check
python -B -X utf8 tests/pcb/offline_demo.py --out target/pcb/验收
```

### 跨版本联算

下列命令均从仓库根目录执行。热反馈使用给定器件热源。若要叠加直流铜损，暂停和恢复须引用同一上游直流记录。

```powershell
$exe = ".\target\release\ddea.exe"
& $exe pcb analyze eka --preset buck --out ideal-buck
& $exe pcb analyze eka --preset closed-loop --out buck-control
& $exe pcb analyze eka --preset load --out load-table
& $exe run tests/pcb/parasitics/eka-l1.ddec --out l1-record
& $exe pcb analyze eka --l1 l1-record --window tests/pcb/parasitics/eka-window.json --out replay
& $exe pcb analyze eka --preset feedback --stop-s 60 --out pause-60
& $exe pcb analyze eka --preset feedback --resume pause-60 --out cycle
& $exe pcb analyze eka --preset pdn-quick --out cold
& $exe pcb analyze eka --preset pdn-quick --temperature-from cycle --out hot
& $exe pcb compare cold hot --out 冷热对照.md
& $exe pcb analyze eka --preset emi --source-from ideal-buck --out unfiltered
& $exe pcb analyze eka --preset emi-filtered --source-from ideal-buck --out filtered
& $exe pcb compare unfiltered filtered --out 传导对照.md
```

- **热态映射**　稳态取最细档网格，热循环取最后已提交时刻。用各铜单元的面积加权平均，按假设系数 0.00393/K 修正 20 ℃ 的互连电阻和集肤极点。电容 ESR 采用器件自己的温度系数。此处没有模拟局部温度梯度对各支路的不同影响。
- **传导激励**　默认演示为 8 A 输出。关联理想双相记录时使用真实计算得到的门极和电感电流，每相约 1 A。检查末四周期一致性，按同一 10 ns 时钟延拓 128 周期，采用 40 ns 升余弦边沿和 35 MHz 低通。机壳寄生为假设，不能将两种负载的结果直接排序。
- **参考面与带宽**　输入传导评估限于指定 LISN 与端接。正线在 4.5 MHz 的同频衰减约为 10.76 dB，但 150～495 kHz 段的最高读数从约 53.75 升到 63.33 dBµV。滤波后没有获得全频段改善，未对稳定性和法规符合性作结论。

## 原理图与独立数值检查

T05 使用 24 V 输入、6 Ω 负载、两相 22 µH、232 µF 总输出电容、250 kHz 互补 PWM。以高侧导通时电流从开关节点流向输出为正，理想化低侧分流回路。20 周期共 8,000 拍，输出均值 12 V，每相均值 1 A，纹波峰峰值 1.090909 A。闭环另将 J4 回路降阶模型按低频串联电阻及含互感的电感编译到 L1，C10 位于 J4，其他电容集中在 C106。逐拍表独立核对 ±8 mV 两组地偏移下的 ADC、上下管和下一拍 PWM。闭环增益、分压和采样规则均为演示参数。

T06 将整机数据分成 18 个参数辨识点和 3 个独立留出点。在 0.9 A 分段，按比例调节稳态方程 `Vout = Vin × [D₀ + 0.01 × (12 − Vout)] − Rd × Iout` 拟合占空偏置和等效下垂。损耗按 `P₀ + aI + bI²` 估计，采用理想均流假设。整机损耗包括辅助供电。空载预测输入功率 1.94834 W，原表为 1.9468 W。辨识结果与 21 行逐行偏差保存在 `result.json` 和 `load.csv`。

| 留出行 | 负载 | 输出实测 / 预测 V | 输入电流实测 / 预测 A | 效率实测 / 预测 % | 电压相对偏差 | 效率偏差 |
|---|---:|---:|---:|---:|---:|---:|
| 12 | 2 A | 11.0797 / 11.08328 | 0.98958 / 0.98950 | 89.71447 / 89.75032 | +0.03231% | +0.03584 个百分点 |
| 21 | 8 A | 10.6532 / 10.64672 | 3.67723 / 3.67675 | 94.21372 / 94.16875 | −0.06084% | −0.04498 个百分点 |
| 23 | 10 A | 10.5534 / 10.52986 | 4.57387 / 4.56249 | 93.94642 / 93.97067 | −0.22307% | +0.02426 个百分点 |

其余专项证据如下。

- V15 在 Windows 11 x64、Ryzen 9 7940HS、单求解线程下，预热后三次 20 万三角形组装至写入耗时中位数 1.316779 s，三次峰值工作集最高 38,486,016 B。运行中取消耗时约 0.034 s。本项记录特定机器的阶段测试，不能外推到整板多物理工况。
- V36、V37 使用[独立对照](../tests/pcb/parasitics/README.md)复核双脉冲及 4.5 µs 通用 L1 窗口。窗口内两次门极切换发生在 2 µs 和 4 µs。重放前后完整 L1 记录摘要一致。独立 ngspice 46 复核使用本机求解库，发行文件不含该库。
- V47 从 60 s 恢复至 300 s，与一次完成的检查点、138 次提交和累计能量一致。峰值 58.981856 ℃ 出现在 180 s，含器件节点。与最高板面温度分开读数。
- [实测验收工具](../tests/pcb/measurements/README.md)提供测量模板、试验前预算冻结与比较。空白、合成数据和未对齐的记录均不能签收。
- 桌面交互已分项执行 21 个 WebView2 用例，含上述原理图与 PCB 往返定位。完整提取、PI 与热反馈检查采用命令行归档后重开。快速提取、开环、闭环、续算和频谱工况在桌面运行。前 20 项的 189 次请求中 188 次成功，另一次为网格计算中主动取消，用时约 64 ms。双脉冲开通窗从概览 363 点切换到原始 11,601 点。两张热场画布证据均为稳态场，瞬态依据时间轴与切片断言。
- ngspice 46 独立运行 4 份双脉冲网表，峰值、门极扰动、振铃、开通与关断能量的最大相对差为 0.170%。独立重放的窗口末端电流与内核相差约 0.27 µA。

## 本轮软件验收记录

本轮在 Windows 11 x64 开发机完成。以下路径相对于工作树，`target` 下的报告为本机运行产物，不在版本库内。重新执行时使用新的输出目录。工程兼容性检查中的 G1、G2 属于原有工作台，PCB 专项的 PCB-G3 另按板厂工艺与独立验收判定。

| 范围 | 结果 | 复核位置 |
|---|---|---|
| 前端 | 类型检查、构建、449 项测试通过。构建有大于 500 kB 的分块提示 | `target/pcb/integration/ui-*.log` |
| Rust | 格式、全仓发行配置 Clippy、构建通过。634 项测试通过，16 项单列，未计入通过数 | `target/acceptance/g2-vcp4qtsz/02.out` |
| 原有工作台 | WebView2 基础 4 项、A3 共 6 项、G2 共 13 项、A4 共 4 项通过。原 G1 及 G2 报告均为 `ok=true` | `target/acceptance/g2-vcp4qtsz/report.json`、`target/pcb/integration/v3-a4.log` |
| PCB 工作台 | 21 个专项按场景分别执行，原理图和焊盘双向定位、冷态和热态、双脉冲、历史重开与导出均有回执 | `target/pcb/webview/`，含 `eka-schematic.png`、`eka-top.png`、`eka-thermal.png` |
| 便携包 | 12 项解压检查通过，包括在临时目录从头执行两轮工况。追加一项独立解压桌面检查，8 个场景通过。ZIP 内 116 个文件与交付目录逐字节一致，含 50 份登记的 PCB 资源 | `target/pcb/integration/verify-package.log`、`portable-desktop.log`。留存的阶段复算报告在 `target/pcb/eka-offline-my3fdsep/演示报告.md` |
| 实测与对照工具 | 16 项测量流程测试通过，独立三档电源与传导检查 15 次通过 | `target/pcb/integration/measurements.log`、`reference-pi.log` |

16 个常规回归外的用例包含 6 个依赖外部运行条件的用例与 10 个 PCB 大规模、外部求解和样例生成专项。G2 按名称和数量核对，名单在报告的 `rust.ignoredTests` 与 `pcbSeparateTests`。样例刷新会改写源文件，不随回归执行。专项数值和外部库复核以上文对应工况为准。

本轮修复了旧工程内存校验后另存副本、异步预检期间保存按钮状态、通用 L1 短窗的边沿与初态映射。旧 G1 时间设置按原有宿主 100 ns 步进预检。连线测试检查拖动手柄两侧的实际笔画，保留相邻分支不高亮和断线保护断言。

**交付范围**　`target/pcb/portable-v3/DDEAsim-win-x64.zip` 的 SHA-256 为 `48bb1066394a16e4f5da10c45a0bb2e006d4d094395a1f2cdd2a85c0d7fcb9f5`。本次在本机独立解压进行了软件验收。V16 的无开发工具干净机器复核仍待执行。V17 与实板校准缺项继续保留，暂不签发 PCB-G3 和累计发布。

复核本地打包和解压验收时，在已构建的工作树内执行以下命令。

```powershell
$dir = 'target/pcb/portable-' + [guid]::NewGuid().ToString('N')
& .\packaging\build_bundles.ps1 -SkipBuild -OutDir $dir
python -B -X utf8 packaging/verify_bundles.py --output-dir $dir -v
python -B -X utf8 tests/pcb/measurements/test_verify.py -v
```

## 验证入口

- 直流与归档可运行 `cargo test --release --locked -p ddea-cli --test pcb`。桌面实际交互脚本位于 [WebView2 检查](../crates/desktop/tests/webview2_pcb.py)。
- 稳态和瞬态热检查可运行 `cargo test --release --locked -p ddea-pcb --test thermal`。独立依据见 [热试片](../tests/pcb/thermal/README.md)。
- 提取和联算检查见 [寄生试片](../crates/pcb/tests/parasitics.rs) 与 [EKA 专项](../crates/pcb/tests/parasitics_eka.rs)。独立参考输入保存在 [寄生基准目录](../tests/pcb/parasitics/)。
- 在工作树执行 `python -B -X utf8 tests/pcb/pi-emi/check.py --out target/pcb/电源试片`，以独立公式与公开测量核对电源分析和同步检波。
- 频域、阶跃与传导试片可运行 `cargo test --release --locked -p ddea-pcb --test pi --test emi`。传导读数仅用于本工况的工程评估。

## EKA 整板预览与三维热云图

在「PCB 仿真」点「打开 EKA」后切换到「3D 整板」。左键旋转、右键平移、滚轮缩放。「适应」保留当前方向并显示全板。「大图」可用 Esc 还原。清单支持位号、型号和封装检索。原理图联动采用 `eka-buck.ddec` 中唯一匹配的位号。

原板有 119 个封装，包含 105 个实体元件、7 个铜桥、4 个安装孔及 3 个图形。包含原件的 [三维目录](../tests/pcb/models3d/README.md) 记录原板 101 个显式引用。四只无模型引用的 MOSFET 使用项目按尺寸构造的 DFN5×6-8L。合计 24 种网格、47,114 个三角面，GLB 为 1,510,304 B。按 SHA-256 匹配原板，用户另开的版图使用自身铜面、焊盘、通孔和板框。缺少板厚时采用 1.6 mm 并标注为假设。外观中阻焊色、金属色、文字字体为显示近似，不能据此进行机械公差检查。

### 热场人工验收

1. 进入「热与电热」，载入 EKA 工况并运行，或重开双向反馈归档。点击「三维热云图」可直接读取稳态场。
2. 选择板层、物理量，悬停或单击取值，也可定位峰值。单层同时映射在板体两面，翻转视角时仍显示所选层。打开「元件」可以比对热点和器件位置，模型外壳颜色不参与温度计算。
3. 「分层展开」按正面至背面的顺序展开各层。颜色共用全层极值，读数和超温面积仍按所选层。切换时刻后选取瞬态归档帧，只显示该帧的温度。
4. 采用相邻有效单元插值显示颜色，钻孔和板外区域留空。选点直接回查归档，阈值面积按单元面积累计。显示间距不改变求解器的厚度、热阻或边界条件。

| 复核工况 | 板心单元 / ℃ | 当前层峰值 / ℃ | 阈值 / ℃ | 超温面积 / mm² |
|---|---:|---:|---:|---:|
| 双向反馈稳态，层索引 0 | 59.58623 | 67.64796 | 55 | 1298.81655 |
| 双向反馈瞬态，帧索引 1、层索引 1 | 26.56782 | 27.27370 | 26 | 719.03168 |

这些数字来自软件回归归档，供核对三维显示与原始数据的一致性。尚无同板实测校准。

### 三维专项复核

在仓库根目录执行。首次改动模型时先从固定版本原件生成位姿和 GLB，再运行下面的只读检查。桌面脚本使用已构建的宿主、前端和运行时，设置 `DDEA_PCB_EVIDENCE` 可保存画布截图和数值记录。

```powershell
python -B -X utf8 tools/pcb_3d_placements.py --check
python -B -X utf8 tools/test_pcb_3d_placements.py
python -B -X utf8 tests/pcb/models3d/verify.py --glb
node ui/packages/pcb/scripts/build3d.mjs --check
pnpm --filter @ddea/pcb test tests/boardGeometry3d.test.ts tests/thermal3d.test.ts
python -B -X utf8 crates/desktop/tests/webview2_pcb.py WebView2Pcb.test_board3d WebView2Pcb.test_thermal3d -v
python -B -X utf8 packaging/verify_bundles.py --output-dir target/pcb/portable-3d-final VerifyBundle.test_pcb_models3d VerifyBundle.test_pcb_3d_desktop
```

## 装配上的电磁近场与温度

在「PCB 仿真」打开 EKA 后进入「3D 整板」。切换「电磁近场」可用「计算 EKA 近场」生成默认双相激励，或在「传导 EMI」完成分析后点「在 3D 整板查看」。同样可在「温度分布」直接计算稳态温度，或从「热与电热」选择已归档工况。「近场 + 温度」保留元件并将温度贴回板面，空间场仍以顶铜为高度基准。两个记录只按板坐标叠合，不向对方回写功耗、电流或材料参数。

### 读图与适用范围

- 在有效原板上读取两相开关激励。默认输入为 24 V、每相 4 A、250 kHz、半周期错相，边沿 40 ns，占空比 0.47。双线总电流可能抵消部分谐波，各相在不同位置产生的局部场仍可非零。同步双线激励用于核验，LISN 接收机峰值单独显示，外置滤波器仅属于传导网络。
- H 场按[有限直导线的毕奥–萨伐尔积分](https://openstax.org/books/university-physics-volume-2/pages/12-1-the-biot-savart-law)叠加各段电流。E 场按[电荷的库仑场与叠加原理](https://openstax.org/books/university-physics-volume-2/pages/5-4-electric-field)计算。分别累加三个方向的复相量后取有效值范数，单位为 A/m、V/m。该近似不包含完整传播、封装或机壳散射、屏蔽与场间反馈。
- 工作线程计算板框上方 20 个高度的网格，横向步距约 0.8 mm，高度步距 1 mm。体纹理采用全空间峰值为上限的 54 dB 对数色标，切面与体云共享色域。切换高度只改变取样位置。低于色标下限的数值仍保留在原始浮点网格。三维体云为沿视线累积的可视化效果，定量值以所选高度的浮点网格读数为准。
- 热点来自当前探测面八邻域极大值，间距至少 5 mm，忽略低于当前面峰值 3% 的次峰，最多标 5 个。最近顶层焊盘供定位。探头等效为空气中一点，可穿过器件外观，未加入探头方向性和实体干涉约束。位置相近不能证明器件造成干扰，场强也不能直接给出远场辐射功率。
- 热场来自同板归档中的原始热单元。热层选择决定拾取的板温，翻转板面不改变所选层。温升取对应热窗的环境温度。热场选择与空间扫描高度互相独立，读数按各自单位分别给出。

### EKA 样板数值回归

以无外置滤波的双相 EMI 归档及同板的双向电热归档为输入。当前实现按 0.125 mm 栅格核对同网铜面连通，经板上地孔连接回流平面。桥接器件的等效电流路径高 0.5 mm，开关节点和相邻地层的重叠面按 1 mm 分块。输入回路与负载纹波采用等效中心线，未求解各支路高频电流在铜箔宽度上的再分布。

| 选择 | WebView2 首次核验值 | 检查方式 |
|---|---:|---|
| 250 kHz，距顶铜 3 mm，H | 123.017 A/m | 切面局部峰值第一项与点选读数相等 |
| 500 kHz，距顶铜 6 mm，E | 24.828 V/m | 电场切面第一热点与点选读数相等 |
| 顶层稳态板温 | 67.648 ℃ | 对照 40,264 个原始热单元，环境温度 25 ℃，最高温升 42.648 K |
| 联合拾取板心 | 59.586 ℃ | 对照单独温度叠加与热归档中同一位置的读数 |

这些数值用于发现软件回归。独立解析检查覆盖有限电流段、点电荷、正交相及反相场源。未使用同一块板的实测近场作为绝对精度依据。

```powershell
pnpm --filter @ddea/pcb test tests/nearField.test.ts tests/boardHeat.test.ts
python -B -X utf8 crates/desktop/tests/webview2_pcb.py WebView2Pcb.test_board_overlay -v
python -B -X utf8 packaging/verify_bundles.py --output-dir target/pcb/portable-near VerifyBundle.test_pcb_overlay_desktop
```

设置 `DDEA_PCB_EVIDENCE` 可输出 `overlay.json` 与 `eka-overlay-*.png`。运行桌面脚本时，可将 `DDEA_PCB_RECORD_FEEDBACK` 指向本地已验证的双向热反馈完整运行目录。未指定目录时由 CLI 生成归档。
