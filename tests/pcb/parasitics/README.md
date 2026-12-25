# PCB 寄生提取与双脉冲对照

[总体设计第 11 节](../../../docs/PCB%20仿真总体设计与实施计划.md#parasitics)定义 W23～W32 及 V29～V38、V40。下列模型使用 SI 单位，复数是 `[实部,虚部]`。独立数值参考只适用于所列条件。硬件证据单独登记。

## 1　EKA 原板、受控位移和输出端

三份加速记录均为 `ParasiticResult`，每份文件包括板与输入摘要、焊盘对象、原理图实例、三档网格、完整与降阶模型、频扫、质量记录、Touchstone 和 SPICE 文本。由相同[冻结原板](../EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb)生成，界面重放时应先核对原板、提取设置和模型摘要。受控位移的派生摘要依据父版与 C103 平移向量计算。参考资料的来源及许可沿用[测试说明](../测试说明.md)。

| 工况 | 正向电流路径 | 三档末两档最大阻抗幅值变化 | 相位变化 | 末档直流串联电阻 | 末档回路电感 |
|---|---|---:|---:|---:|---:|
| [原板第一相](eka-original.json) | C103.1 → Q101 漏端，Q101 源端 → Q102 漏端，Q102 源端 → R103.1，R103.2 → C103.2 | 1.6021% | 0.3409° | 1.986201 mΩ | 3.867928 nH |
| [移动 C103](eka-relocated.json) | 与上行相同，C103 两焊盘的 x 坐标各减 1 mm | 1.6016% | 0.3409° | 2.187788 mΩ | 4.317504 nH |
| [J4 输出端](eka-output.json) | J4.2 → C106.1，C106.2 → J4.1 | 0.6884% | 0.0451° | 1.372403 mΩ | 4.833292 nH |

原板与位移板的回路电感差约 0.450 nH，大于两次末档变化绝对值之和约 0.057 nH。上述电阻和电感只覆盖选定板段。R103 是单独保留的 10 mΩ 采样器件。位移只在现有实铜上调整接触面，不修改原图、自动布线或移除导体。已检查板框、孔洞、异网及其他焊盘的相交并重做连通性分析。制板前还须确认器件封装间距、禁布区与板厂规则。

- **W23、W24**　每个接触组逐一指定相同实例、网络和铜面的焊盘。对于 Q101、Q102 漏端同号焊盘先取并集再处理端口约束。按各铜段单独施加 1 A，物理网格与直流内核共用，独立端口共用铜域时拒绝重复积分。铜温 20 ℃、电阻率 1.72×10⁻⁸ Ω·m、成品孔径和单侧孔铜 20 µm 为试验假设。
- **W25**　用薄层求解的电流密度作准静态基函数，按三角形与规则方格的交叠面积投影。用双体积格林函数求部分电感，近场作奇异积分变换，远场作二阶近似，FFT 零填充避免首尾绕回。孔筒沿轴向解析积分，使用平均壁半径近似。各导体按所列端序取正，回路电感为电流方向向量与部分电感矩阵的二次型。沿高频带沿用直流面内电流分布，薄板厚度方向采用扩散支路近似。邻近效应、表面粗糙度和辐射未求解。
- **W26**　按实铜投影的逐层可见面积和净间距组装 Maxwell 电容矩阵，中间层实铜阻挡直接耦合。假设相对介电常数 4、损耗角正切 0.018，介损用正权 Debye 松弛支路近似。回流铜域作为显式节点，电场能量为 `VᵀCV/2`。没有求解边缘场和未选浮置导体的再耦合。
- **W27、W28**　直流和 10 kHz～100 MHz 的 81 个对数频点，共 82 点。所有端口流出端在频率响应计算时共参考，参考阻抗 50 Ω。交流阻抗由串联 R/L 和扩散支路与集中电容并联得到。S 参数用 Touchstone 1.x 的 RI 格式，二端口按列，更多端口按行。尺寸大于十分之一波长或请求频点越界时拒绝外推。无源证明检查电阻及外部电感正定、Maxwell 矩阵符号与对角占优、扩散与介损的极点和权重。聚合扩散支路保留电阻高频极限及零频斜率，至少留出五分之一频点，包含极值和带边。阶次按导体串联支路与扩散项计，不含共同保留的介电松弛项。
- **W29**　输出模型的 SPICE 引脚顺序为 `p0 n0 p1 n1 ... ref`，电容接对应导体流入端。对照 P4 的支路出处，原 5 mΩ、手工回路电感由实铜模型替换。原 EKA 两对器件焊盘没有跨层直接重叠，保留两只各 8 pF 作为边缘电容假设。若同端对已有提取耦合电容，则由提取值替换。封装、器件、驱动和 R103 分开登记。支路来源、物理覆盖或端序无法核对时禁止合并。

## 2　独立参考及适用范围

### T12　开口方环与返回平面

按 [FastHenry 用户手册第 1.1、1.2 节](https://www.fastfieldsolvers.com/Download/FastHenry_User_Guide.pdf)重建 [方环](square.inp)和 [L 形带平面走线](plane.inp)。以 [XicTools 固定提交](https://github.com/wrcad/xictools/tree/d4f6bb6e586a156cec87e428608abd61ffb30b97/fasthenry)的 FastHenry 3.0wr 102426 在本机编译并运行。2026-12-25（UTC）核对源包 SHA-256 为 `12C0070E19A1771DF4EA1FDDE0CA6EEEA547F5D115431CE32D861585480F28B2`。源包 `src/fasthenry/induct.c` 开头保留 Massachusetts Institute of Technology 的 2003 年许可条款，项目不分发其程序、源码或文档。参考构建使用 Windows x64、Clang 21.1.8 和内部 SPARSE_SOLVER，替补计时和平台兼容头文件，保留上游数值实现。

[原始参考数值](fasthenry.json)每行依次为频率、实部、虚部。取 `R=Re(Z)`、`L=Im(Z)/(2πf)`。固定单丝方环在 10 kHz、100 kHz、1 MHz、10 MHz、100 MHz 上的 R 均约为 3.43966 mΩ，L 约为 1.59836 nH。另用 [独立截面积分](reference.py)生成[数值参考](t12.json)，结果为 3.439655 mΩ、1.598365 nH。均流模型未考虑趋肤与邻近，算法测试应采用相同的原始单丝假设。产品的 50、25、12.5 µm 三档直段投影得到约 1.6252、1.6256、1.6258 nH，五频与两份独立参考的偏差均小于 5%。

返回平面以 0.1 Hz 近似直流，参考 R 为 120.061 mΩ，L 为 29.525 nH。铜面模型将线端及平面节点表示为有限接触电极，计算分别约 119.450 mΩ、28.345 nH。手册另一个极限频率 10¹⁹ Hz 已超出准静态适用带，仅保存原始输出，不接受外推。

### T13　电容、端口与夹具

均匀平行板解析值为 35.416751 pF。独立[边界元脚本](plate.py)取 10 mm × 10 mm 的有限正方形极板、间距 0.1 mm、无限均匀介质、相对介电常数 4，使用含边缘场的常量电荷面元、解析势系数与共轭梯度。每边 64、128、256 个面元的[结果](t13.json)依次为 36.661845、36.776843、36.850804 pF。平行投影近似对末档的相对差约 3.89%，该结论限于这组尺寸与边界。

[Beatty 生成脚本](beatty.py)按 [scikit-rf IEEE 370 示例](https://scikit-rf.readthedocs.io/en/latest/examples/networktheory/IEEEP370%20Deembedding.html)构造原始被测件、左右夹具、级联网络和改变线宽的双倍直通。2026-12-25（UTC）用 scikit-rf 1.8.0、SciPy 1.16.3、NumPy 2.3.5 计算，[固定十个频点](beatty.json)覆盖 100 MHz 至 10 GHz。以 50 Ω 为参考，各频点从已知夹具复数 S 参数去嵌并恢复原被测件，逐项比较绝对误差。双倍直通另用作阻抗失配反例。该用例验证已知夹具的去嵌计算，不宣称符合完整 IEEE 370 校准规范。示例频带独立于 EKA 寄生模型。

## 3　T14、T15 开关对照与硬件证据

[双脉冲内核](../../../crates/pcb/src/parasitics/switching.rs)把换流回路单独接成试验夹具。初态为 24 V 直流源、上下管关断、5 µH 电感电流为零。下管首次关断后，上管体二极管提供续流路径。试验电感接在母线和开关节点之间。三组统一使用 10 V 门极脉冲、5 Ω 栅极电阻、20 ns 上升和下降时间、上下管封装电感及损耗、固定 Cgs/Cgd/Cds、连续双向饱和沟道和分段线性体二极管。默认下管驱动参考为板上源端，可切至远端地，测量的 Vgs 始终为芯片内部栅源差。默认器件参数是试验假设。没有求解器件非线性电容、体二极管反向恢复和自热。器件和激励在理想、手填与提取三个工况之间保持一致。

门极四个边沿起点为 0.1、2.1、2.5 和 2.9 µs。关断积分窗为 2.06～2.35 µs，开通积分窗为 2.46～2.75 µs。Vds 是芯片漏源电位差，Vsw 对地，Ids 按流入低侧漏极为正。每段线性插值的 Vds 与 Ids 乘积按二次多项式积分，保留反向能量。Vgs 扰动取第一次下降沿结束至关断窗口末端的最大绝对值，含驱动与米勒平台残余。判断误导通还要核对驱动、电流通道和沟道电流。振铃频率由关断窗中可分辨的同向峰间隔估计。原板的开通积分含正负功率抵消，对时间步长特别敏感，不能把它直接当作开关管发热或布局收益。

以下是 0.1、0.05、0.025 ns 三档梯形积分的末档结果。最大变化为后两档峰值、Vgs 扰动、振铃频率与两项能量的相对变化上界。低侧器件端子测点相同。

| 接线 | Vds 峰值 (V) | Vgs 扰动 (V) | 振铃 (MHz) | Eon (µJ) | Eoff (µJ) | 最大变化 |
|---|---:|---:|---:|---:|---:|---:|
| 理想 | 32.7482 | 5.2609 | 56.1073 | 0.657786 | 1.199290 | 0.0040% |
| 手填 | 40.8781 | 5.1901 | 25.1331 | 0.410674 | 1.979475 | 0.0325% |
| 原板 | 35.5192 | 5.2688 | 41.9496 | 0.016457 | 0.996423 | 0.5857% |
| 移动 C103 | 35.8114 | 5.2625 | 40.9239 | 0.465089 | 1.178939 | 0.0654% |

**硬件精度待验证。** 目前没有匹配原板与移动版的同步原始双脉冲实测。V40 要求逐板追踪版图摘要、板号、夹具描述、试验配置摘要、母线、负载、温度、门极参考与四个边沿起点。先冻结器件、Rg、工况和测量预算。再提供共用绝对时标的 Vds/Vgs/Ids、三路探头延迟与带宽。边沿起点误差须在最短门极过渡时间的 5% 内。按“测量时刻 = 对齐时刻 + 通道延迟”线性插值，要求两个积分窗都有有效支持。逐指标用绝对误差加测量不确定度核对预算，跨越预算边界留待验证。没有同步 Ids 时只判电压与振铃。缺实测、反转电流极性或错配门极时序均有专门测试。合成回放只核对对齐与误差判定流程。

## 4　V37 通用 L1 开环窗口

**开环重放（不向 L1 反馈）**。使用 [EKA 第一相简化激励](eka-l1.ddec)生成真实的 `circuit-l1/1` 归档。L1 是夹持 24 V 母线、12 V 输出的半桥，22 µH 电感对应 L101，初始 4 A，250 kHz、50% 互补，未包含另一相和闭环控制。[裁窗映射](eka-window.json)按冻结通道的节点、参考、驱动和电感名绑定，提交序号从 1 开始，闭区间 1～11 对应绝对秒 0～4.5 µs。原始通道是电压 V、从 SW 到输出的电流 A、无量纲门极 0 或 1。起点取已提交右极限。旧版 G1 刻度记录仍经原有入口。

[真实提交帧](eka-commits.json)来自上述 L1 工作进程的 `waves/1.json` 中 `frames` 数组，保留浮点精度。运行输入摘要 `e8deb515eaf1615c46eaeba28a3b4b80c475897f22c026f7dc13c29a8f781c66`，计划摘要 `1049298d9eb3ae7019b867e7ef4457a3e94f333d8764df962c415a3bebb61a3a`。2 µs 与 4 µs 的两路同刻切换分别由 2.25 µs、4.05 µs 的提交帧携带。[归档适配器](../../../crates/runtime/src/pcb/experiment/window.rs)按 eventTime 合并同刻边沿，并核对每次提交的左右值、单位、顺序、初态和完整性。重复电平、门极重叠、非整数电平、错接、缺初态、缺边沿或时间轴不连续都会阻止重放。测试还保留窗口之外的记录并检验其摘要不变。

[短窗内核](../../../crates/pcb/src/parasitics/replay.rs)使用实际上下管驱动时序和初始储能。与双脉冲夹具不同，输出电感由开关节点接至输出，正向电流流向负载。母线和输出电压在短窗内按起点保持，未观测的封装和板级初态按导通与续流路径分配，介质和趋肤状态按稳态近似。按提交事件切分积分步，切换步长时继承已收敛的动态支路状态。网表使用相对时间，波形保留绝对秒。两次重放的输入摘要、所有波形与网表应相同。原始归档及其后续采样仍完整可读。带 ADC 和下一拍 PWM 的反馈在 W32 独立的[双相控制测试](../../../crates/runtime/src/pcb/experiment/buck.rs)中验证，不能从此开环窗口推断控制响应。

## 5　定向复现

在仓库根目录使用 PowerShell。默认单测直接使用版本库中的小型数值参考和 EKA 加速记录，不需要第三方程序。板级预检会分别核对 L101、L201、两相 Q 管及回流端口，四段模型合并时再核对第一相引脚、物理焊盘、端序与原理图路径。

```powershell
cargo test --release --locked -p ddea-pcb --test parasitics --test parasitics_eka
cargo test --release --locked -p ddea-runtime --lib pcb::experiment::window::tests
```

如需验证实际 L1 工作进程，使用一个新的目标目录。下列测试包含重读源记录与完整性反例。

```powershell
cargo build --release --locked -p ddea-cli --bin ddea --bin ddea_worker
$run = Join-Path 'target/pcb' ('l1-window-' + [guid]::NewGuid())
& ./target/release/ddea.exe run tests/pcb/parasitics/eka-l1.ddec --out $run
$env:DDEA_PCB_L1_RECORD = (Resolve-Path -LiteralPath $run).Path
$out = Join-Path 'target/pcb' ('replay-' + [guid]::NewGuid())
& ./target/release/ddea.exe pcb plan eka --l1 $run --window tests/pcb/parasitics/eka-window.json
& ./target/release/ddea.exe pcb analyze eka --l1 $run --window tests/pcb/parasitics/eka-window.json --out $out
& ./target/release/ddea.exe pcb verify $out
cargo test --release --locked -p ddea-runtime --lib pcb::experiment::window::tests -- --include-ignored
Remove-Item Env:DDEA_PCB_L1_RECORD
```

仅验证数值复算时以下三项不写入版本库。原板与移动版会重复三档提取、支路合并、动态求解及模拟测量对照。建议串行以控制峰值内存。

```powershell
cargo test --release --locked -p ddea-pcb --test parasitics_eka t15_eka -- --ignored --test-threads=1 --nocapture
cargo test --release --locked -p ddea-pcb --test parasitics_eka t23_eka_output -- --ignored --nocapture
```

只有明确需要刷新版本库中的三份 EKA 加速记录时，才执行下列生成命令。完成后检查板摘要、设置摘要、网格变化、留出频点和基准差异。三份记录合计约 615 kB，在本机串行重建用时约 252 s，仅供估计。

```powershell
$env:DDEA_PCB_REFRESH_EXTRACTS = '1'
cargo test --release --locked -p ddea-pcb --test parasitics_eka rebuild_eka_examples -- --ignored --nocapture
Remove-Item Env:DDEA_PCB_REFRESH_EXTRACTS
```

复核 T12/T13 时，在独立 Python 环境提供 NumPy 2.3.5。另为 Beatty 示例使用 SciPy 1.16.3、scikit-rf 1.8.0、pandas 3.0.1 及 typing_extensions。可将依赖置于 `target/pcb/references/skrf/`。各脚本把 JSON 写到标准输出，原始结果保留在本目录。FastHenry 使用上文固定版本归档，输出位于 `target/pcb/references/fasthenry/local-*/` 的各试片子目录。

```powershell
python -B tests/pcb/parasitics/reference.py
python -B tests/pcb/parasitics/plate.py
python -B tests/pcb/parasitics/beatty.py
$pkg = 'target/pcb/references/fasthenry/upstream/fasthenry/fasthenry-3.0wr-102426.tar.gz'
& ./tests/pcb/parasitics/fasthenry.ps1 -Archive $pkg
```

### 独立 P4 求解

仅在 Windows x64 的显式验证中需要。按 [P4 依赖说明](../../../docs/P4-dependencies.md)从官方固定版本获取 `ngspice-46_dll_64.7z`，使用专用目录 `target/pcb/references/ngspice/`。先核对归档 SHA-256，匹配后仅提取 `Spice64_dll/dll-vs/ngspice.dll`、`Spice64_dll/dll-vs/libomp140.x86_64.dll` 与 `Spice64_dll/include/ngspice/sharedspice.h`。本次核对结果如下。

| 文件 | SHA-256 |
|---|---|
| 官方 46 VS 归档 | `5c03f25709d6ea7d1e58a82ebe7c1e6eb5177f266787466bf0c716791ba26e4c` |
| ngspice.dll | `e5ef5b70cfd08a63cdfdb40fa2b610735921f624c53848363f33b20d05169576` |
| libomp140.x86_64.dll | `644c49149f8a5d9275a83e9331a0adbd14620f930190e985d30b842107123597` |
| sharedspice.h | `ffb40ac58ce54227cc617d6ae35494b72fad2b45ed83f311dab7d633113d302a` |

[验证用例](../../../crates/pcb/tests/parasitics_spice.rs)只将本模块生成的固定测试网表交给项目现有的 P4 执行器 `ddea_spice`。每次子进程使用独立工作目录和隔离的启动文件，核对两个 DLL 和网表的摘要。Vsense 串接低侧封装漏极导线与芯片，电流正向流入漏极。网表、算法和器件模型保持原有物理假设。原生求解器与 ngspice 的交叉结果可检验离散化和网表生成，不能代替硬件精度测试。库、头文件、第三方源码和可执行文件不随仓库分发。

```powershell
cargo build --release --locked -p ddea-cli --bin ddea_spice
cargo test --release --locked -p ddea-pcb --test parasitics_spice -- --ignored --nocapture --test-threads=1
```

ngspice 46 在四份网表上独立求解瞬态。以下最大差取各行五个量相对原生求解末档的最大绝对相对差。两边采用相同的带符号能量积分定义。外部解按自适应时间序列中前四个局部峰值计算振铃频率，不调用原生求解器的峰值插值算法。

| 接线 | 样点数 | Vds 峰值 (V) | Vgs 扰动 (V) | 振铃 (MHz) | Eon (µJ) | Eoff (µJ) | 最大差 |
|---|---:|---:|---:|---:|---:|---:|---:|
| 理想 | 128117 | 32.748564073 | 5.26090389 | 56.100982 | 0.65780468 | 1.19926780 | 0.01125% |
| 手填 | 128309 | 40.878057276 | 5.19006085 | 25.130890 | 0.41067271 | 1.97946205 | 0.00883% |
| 原板 | 128043 | 35.519512938 | 5.26879662 | 41.943376 | 0.01642917 | 0.99638954 | 0.16969% |
| 移动 C103 | 128062 | 35.811492840 | 5.26254363 | 40.927694 | 0.46507830 | 1.17892428 | 0.00926% |

同一套 0～4.5 µs 开环重放激励在 P4 得到 45,073 个采样点，末端电感电流为 4.250805019 A。原生解为 4.250805291 A，相差约 0.27 µA。两项定向外部求解用例均通过。各份网表可用上面的命令重新生成并查看运行输出中的网表 SHA-256。

以上证据覆盖物理端口、电磁模型、板级支路、试验夹具和重放的数值实现。厂商器件模型许可、同板双脉冲原始记录及探头校准数据仍需单独提供。整机负载曲线不能替代这些证据。
