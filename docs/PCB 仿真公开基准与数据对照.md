# PCB 仿真公开基准与数据对照

**主展示工程选用 EKA 双相同步 Buck。** 一份原理图、一份四层 PCB、一套稳定的位号和端口贯穿 V1.0 至 V3.0。演示从「两相到负载的压降是否相同」开始，接着看哪里发热、哪些路径造成开关过冲、升温后损耗如何变化，最后比较去耦和输入滤波。这套板已具备真实几何和 21 个整机负载实测点。五版演示入口与软件验证进展见[实施记录](PCB%20仿真实施记录与验收证据.md)。

**公开资料的覆盖范围**　目前核对到的项目中，没有一套同时公开了可直接导入的设计、工艺证明、分段四线压降、同步双脉冲、完整热时间序列、多端口阻抗和传导原始波形。验收报告保留三栏，分别是同板操作能否完成、算法是否通过独立基准、硬件误差是否通过同板测量。每栏独立填「通过」「失败」「待验证」并链接证据。没有同板测量时仍可演示计算过程，但不签收对应的硬件精度。

[同板演示](#demo) · [已复核的直流算例](#dc) · [各功能的独立基准](#sources) · [SEPIC 实测资料](#sepic) · [同板补测清单](#measurements)

<a id="demo"></a>
## 1　同一套 EKA 工程如何贯穿所有功能

[打开 KiCad 工程](../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pro) · [主原理图](../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_sch) · [双相共用的功率级分图](../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/buck_stage.kicad_sch) · [四层 PCB](../tests/pcb/EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb) · [21 点 CSV](../tests/pcb/Buck负载实测.csv) · [上游实测说明](https://github.com/Blaze-Pascal/EKA-PiF-MCU_PSU/blob/ab8d1e7eaecc3c129894ebfddc4d5dfca6c89705/README.md#results--verification)

冻结提交 `ab8d1e7eaecc3c129894ebfddc4d5dfca6c89705`。板为 KiCad 9，76 mm × 74.25 mm，119 个封装，193 个独立过孔。每相 22 µH、250 kHz。以[测试资料清单](../tests/pcb/SHA256SUMS)识别源文件，保留[原许可](../tests/pcb/EKA-Buck-ab8d1e7/LICENSE)。打开工程副本，保留分图的相对目录。所有改动保存在派生配置或副本，列出父版摘要与改动清单。

### 1.1　先锁定端口和测点

| 在演示中选择 | 实际连接及注意事项 |
|---|---|
| 输入和输出 | J1.1 为输入正端 `Net-(J1-Pin_1)`，J1.2 为 GND。输入连接器到内部 VIN 之间的网络须保留。J4.2 为 OUT，J4.1 为 GND。测输出电压时同时保存这两个焊盘 |
| 双相输出 | 第一相 L101.1 在开关节点，L101.2 接 OUT。第二相用 L201.1、L201.2。两条路径汇合到 J4.2。电流采样按分图实例和修订记录核对极性 |
| 第一相换流 | C103、C104、C105 各 10 µF，跨 VIN 和 GND。Q101 高侧 AONS66406，Q102 低侧 AON6144。两个器件均按 1～3 源极、4 栅极、5 漏极建立接触组，保留同号多焊盘 |
| 开关与回流 | Q101 源极、Q102 漏极和 L101.1 对应开关节点。Q102 源极经采样支路 R103（10 mΩ）回地。Vgs 对本管源极，Vds 跨本管漏源，Vsw 对指定地。第二相核对 Q201、Q202 和 L201 |
| 输出去耦与热测点 | C106、C107、C108 各 22 µF，跨 OUT 和 GND。C10 为 100 µF，C10.2 用作直流回流选段端点。热测点另标 Q101、Q102、L101、R103 及第二相对应器件的具体表面和坐标 |

同一逻辑网络内的焊盘在板上有空间距离，提取时保留其间的实际阻抗。将所有 GND 焊盘直接合并会消除希望观察的回流压降和共源效应。

### 1.2　演示脚本与出口条件

以下为计划中的一套演示。带「假设」的工况用于复算，各次 A/B 只改变表中指定的一项。用户在同一个工程内切换工况，保留视图选择和原板摘要。对照其他板的数据时单独显示项目名和板号。

| 环节与用例 | 操作 | 应看到什么 | 当前依据或缺口 |
|---|---|---|---|
| 原理图与整机 T03、T05、T06 | 从主图打开两个功率级实例。先运行 24 V、6 Ω、50% 占空比的理想模型，再切换作者的实际负载点 | 理想双相错开 2 µs，均值 12 V。实测页逐行列出电压、效率及偏差 | 图纸和 21 点已有。理想模型、匹配实物的控制与损耗模型分别验收 |
| V1.0 直流 T04 | 选择三条路径，逐条注入 1 A。只改变一只回流过孔的孔铜厚度 | 观察两相压降与指定孔的分流变化，区分已分辨和未分辨的差异 | [六组 CLI 结果](#dc)已核对。板厂孔铜、四线读数待补 |
| V1.5 稳态热 T11 | 选一份冻结铜损及互不重复的器件功率表，假设环境 25 ℃，裸板正反面换热系数从 10 改为 20 W/(m²·K)，其余边界固定 | 由热点回到位号，查热源积分、热流、板温和壳温，缺封装模型时不显示结温 | 待补热材料、封装热路、损耗分配及同板热像 |
| V2.0 寄生与联算 T14、T15 | 固定第一相电气工况。仅移动 C103 并更新必要连线和铺铜。分别在原板和副本提取换流回路，比较理想、手填和提取三组波形 | 从回路 L、耦合与端口定位到 Vds 峰值、Vgs 扰动、振铃与能量。双脉冲用独立激励。短窗显示 **开环重放（不向 L1 反馈）** | 待补介质参数、器件与驱动模型、探头参考和同步电流。改版差异不预设正负 |
| V2.5 瞬态电热 T19 | 假设输入 24 V、初始及环境 25 ℃，0～60 s 为 2 A，60～180 s 为 8 A，180～300 s 为 2 A。先单向，后开反馈，中途暂停并恢复 | 同屏查看负载、两相损耗、铜温、壳温、峰值时刻和冷却曲线，追溯到原始时间窗 | 这是拟定仿真激励，不能用三个稳态点插出实测曲线。待补温变参数和同步热记录 |
| V3.0 电源完整性 T20、T21、T23 | 在 J4.2 相对 J4.1 注入小信号，指定源端终接与控制环状态。比较 C106 在位和移除，再用同一端口做负载阶跃 | 阻抗峰、目标线、反谐振与输出跌落能相互定位。把更换器件与移动布局分成两次研究 | 需要偏置下的 C、ESR、ESL 和安装寄生。待补同板阻抗与负载波形 |
| V3.0 传导 EMI T22、T23 | J1 两线接入外部 LISN 模型，固定线缆、地和接收机。仅切换同一外置输入滤波网络 | 比较正负线、共模、差模及各频段峰值，查看原始谱、检波设置与超出有效带的区域 | 待补共模返回、滤波器宽带参数、同板同步波形与接收机原始记录 |

**演示包验收**　W56 在允许分发的范围内提供工程入口、工况清单、模型及来源、父版和差异、计算记录、实测附件索引及逐项报告。首屏显示哪些工况可以重算、哪些只有历史数据、哪些缺输入。离线从任一结果返回原理图和板上对象，切换原版和派生版不改写原件。每页分别标明计算值、上游测量、项目假设和待补项。公用求解器试片和无效输入反例在后台单独执行，不需要演示者换板。

### 1.3　把整机实测用在正确的位置

[原始工作簿](../tests/pcb/EKA-Buck-ab8d1e7/plots/Sprawnosc.xlsx)的 `Arkusz1` 第 3～23 行是整机工况。第 21 行输入 24.60 V、3.67723 A，输出 10.6532 V、8 A。输入功率 90.459858 W，输出功率 85.2256 W，效率 94.2137%，差额 5.234258 W。差额包含整机边界内的各类损耗，只能用作总量核对。若已按元件和铜段分配热源，不能再叠加这笔功率。作者另给出 25 V 空载纹波，单相约 35 mV、双相约 7 mV 峰峰值，只比较趋势。

执行 [T05、T06](PCB%20仿真总体设计与实施计划.md#reference-cases) 时保留 2 A、8 A、10 A 三个独立验证点。模型开发期间若已用这些点拟合，需另取留出点并记录变更。理想模型的 12 V 目标与整机实测的 10.6532 V 分属不同工况。

<a id="dc"></a>
## 2　当前可复核的演示片段

在 PCB 专项工作树中，以现有 Release 命令行程序和[分析配置](../tests/pcb/studies/)计算 T04。每组都以 20 ℃、1 A 独立求解，三档网格。圆孔按成品内径处理，单侧镀铜假设为 20 µm。B 组只把坐标 (162.8, 78.6) mm 的 GND 过孔 `4e12e107-7fbc-4753-b674-5cf1183c57be` 改为 10 µm。六份记录均通过 `pcb verify`，末两档收敛。保留板外未填充区已排除的诊断。下列数值为本次运行记录，不能据此设置硬件误差门限。

| 独立路径 | A 组最细档压降 | B 组最细档压降 | 对照入口 |
|---|---:|---:|---|
| L101.2 → J4.2 | 0.941154406 mV | 0.941154406 mV | [A](../tests/pcb/studies/t04-l101-a.json) · [B](../tests/pcb/studies/t04-l101-b.json) |
| L201.2 → J4.2 | 0.935235866 mV | 0.935235866 mV | [A](../tests/pcb/studies/t04-l201-a.json) · [B](../tests/pcb/studies/t04-l201-b.json) |
| J4.1 → C10.2 | 0.348455304 mV | 0.348566369 mV | [A](../tests/pcb/studies/t04-gnd-a.json) · [B](../tests/pcb/studies/t04-gnd-b.json) |

**局部和整体的差异**　指定孔 F.Cu → In1.Cu 段电流从 21.8059 mA 变到 16.6938 mA，下降约 23.44%，该孔段电阻比约 2.064516。回流选段总压降仅变化 0.1111 µV，小于两组末档压降变化绝对值之和 1.9917 µV，报告标注「当前网格下差异未分辨」。一个过孔分流明显改变，不能由此推断整板压降同等变化。两相共享铜面，独立注流结果也不能直接相加作整机热源。

**复算示例**　在具备 Python 3 和 PCB 命令的工作树根目录执行，预留至少 1 GiB 的结果空间。以下命令生成新的结果目录，只复算回流 A/B。其余两条路径可把 `gnd` 换成 `l101` 或 `l201`。

```powershell
python -B -X utf8 tests/pcb/verify.py
if ($LASTEXITCODE -ne 0) { throw '参考资料校验失败' }
$exe = '.\target\release\ddea.exe'
$run = Join-Path 'target/pcb' ('demo-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $run -ErrorAction Stop | Out-Null
foreach ($variant in 'a', 'b') {
    $out = Join-Path $run $variant
    & $exe pcb run "tests/pcb/studies/t04-gnd-$variant.json" --out $out | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "求解失败，组别 $variant" }
    & $exe pcb verify $out | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "记录校验失败，组别 $variant" }
}
& $exe pcb compare "$run/a" "$run/b" --out "$run/对照.md" | Out-Null
if ($LASTEXITCODE -ne 0) { throw '回流对照失败' }
Get-Content -LiteralPath "$run/对照.md" -Encoding UTF8
```

输入校验只核对原件与解析值。计算完成后，查看各组 `report.md` 的网格、守恒、材料假设和诊断，在 `vias.csv` 按对象 ID、档次及层对复查分流。V17 仍缺制造证明，V18 仍缺四线测量。详细口径见[首版验收矩阵](PCB%20仿真总体设计与实施计划.md#cases)。

<a id="sources"></a>
## 3　各项功能用什么数据判对错

解析试片验证公式和实现，公开基准验证边界和算法，实测资料验证特定样品。以下资料与项目通过门限分开管理。T01～T07 的存放状态见[测试资料索引](../tests/pcb/README.md)。T08～T23 的软件试片及离线命令见[实施记录](PCB%20仿真实施记录与验收证据.md)。下表列出独立资料，其中部分仅作线上参考。

| 功能与用例 | 可独立核对的来源和目标 | 对照方法与适用范围 |
|---|---|---|
| 直流 T01、T02 | [铜条解析参数](../tests/pcb/analytical/strip_50mm.json)在 10 A 下约 49.142857 mV。[padne 长线](https://github.com/atx/padne/blob/acab836b1b2d346ec1b28184b8f64f3a0225a4b9/tests/test_solver.py#L1685-L1699)在 1 A 下的上游测试区间为 0.23～0.25 V | 各自使用原尺寸、材料和接触边界。复核符号、半电流和损耗缩放。后者为软件回归区间 |
| 图板对应、控制与效率 T03～T07 | EKA 原图、板、[21 个负载点](../tests/pcb/Buck负载实测.csv)。另有 [TI PMP31365 资料](../tests/pcb/ti-pmp31365/README.md)和[测试报告](https://www.ti.com/lit/pdf/slvt225) | EKA 分别核对拓扑、理想时序和实际工作点。TI 的图 2-7、2-8 可检查热像读数，图 2-9 为环路响应，图 3-1、3-2、3-5 用于波形核对 |
| 稳态热 T08～T11 | [NAFEMS P18 T4 复现规格](https://docs.coreform.com/cifa/latest/verification-manual/problems/heat_transfer/steady_state/nafems-p18-t4/nafems-p18-t4.html)。板宽 0.6 m、高 1 m、厚 0.05 m，导热率 52 W/(m·K)。下边 100 ℃，左边及前后绝热，上边和右边向 0 ℃ 环境对流，h=750 W/(m²·K) | E 点 (0.6, 0.2) m 为 18.3 ℃。先验证解析热阻与孔壁，再验证二维边界。真实板面测温另见下节 |
| 电阻、自感与互感 T12 | [FastHenry 用户手册](https://www.fastfieldsolvers.com/Download/FastHenry_User_Guide.pdf)第 1.1、1.2 节的方环和带返回平面走线 | 按原几何、单位、端口、材料和频率独立运行，保存分段参数和原始复阻抗。用实部与虚部除以角频率分别得到 R 与 L。手册提供复现方法，仍需生成冻结曲线 |
| 电容、复数网络与去嵌 T13 | 解析平板约 35.42 pF。[scikit-rf 的 IEEE 370 示例](https://scikit-rf.readthedocs.io/en/latest/examples/networktheory/IEEEP370%20Deembedding.html)提供已知被测件和夹具的合成网络 | 先验证电容，再对齐参考阻抗和端序，去嵌后与已知被测件逐频对照。合成网络不代表实板校准 |
| 开关与寄生 T14、T15 | [已有 24 V Buck 基线](TI-L2.md)和[独立双脉冲流程](P4.md)。实物开关节点的对照可参考下节 SEPIC 图 61～64 | 用已知电流斜率和能量窗查极性、参考点和积分，再验原板与派生版。波形截图缺同步 Ids 时只核对可辨识的幅值和时间 |
| 瞬态热 T16、T17 | [NAFEMS P18 T3 复现规格](https://docs.coreform.com/cifa/latest/verification-manual/problems/heat_transfer/transient/nafems-p18-t3/nafems-p18-t3.html)。杆长 0.1 m，导热率 35 W/(m·K)，密度 7200 kg/m³，比热 440.5 J/(kg·K)，侧面绝热，初温与 A 端均为 0 ℃，B 端为 100 sin(πt/40) ℃ | 沿 A 到 B 的 0.08 m 处，32 s 为 36.60 ℃。配合 T16 的 20 s 单极点解析值，分开判断时间步进和空间离散 |
| 电热反馈 T18、T19 | [Nexperia AN11261](https://assets.nexperia.com/documents/application-note/AN11261.pdf)第 6.1 节给出 BUK7S1R0-40H 的 1 W 单脉冲、基座 0 ℃ 示例 | 按指定器件验证瞬态热阻抗。反馈方向和稳定温升用 T18 铜条解析解验证。EKA 的器件需另配模型 |
| 去耦和阻抗 T20、T21 | [Zenodo 无源元件和组合网络实测集 v1](https://zenodo.org/records/23259842)数据页列出 CSV、MATLAB 及 Touchstone，实际 ZIP 内未见单独 CSV。阻抗分析仪 40 Hz～110 MHz 共 801 点，50 Ω 矢量网络分析仪（VNA）9 kHz～110 MHz | 已归档 [L4RI.S1P 和独立复算](../tests/pcb/pi-emi/README.md)。对 1～10 MHz 的 98 个留出频点检验串联 RL 模型，单元件结论不适用于 EKA 整板 PDN |
| 阶跃、热与传导 T22、T23 | [TI LM5149-Q1EVM-400 用户指南](https://www.ti.com/lit/ug/snvu820/snvu820.pdf)图 6-5 为 48 V 下 4→8 A、1 A/µs 阶跃，图 6-13 为 48 V、5 A 的传导结果，图 6-14 为 48 V、8 A 的热像 | 读取图 7-1 和层图确认拓扑。不同工况分开对照。图 6-12 的环路波特图不能充当输出阻抗。原始读数不足时只做趋势或读图范围检查 |

冻结一条新基准时，登记链接、版本、下载日期、许可、文件摘要、仪表设置、数据列和单位。外部曲线需保留原件和取点过程，给出像素、舍入与仪器误差。读图分辨率不足时标记「无法判定」。禁止用当前求解器自身的结果充当独立正确值。

<a id="sepic"></a>
## 4　补充实测样板 SEPIC A/B

[Kardos Milan 的 SEPIC 项目](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/README.md)在同一设计系列中给出两版 KiCad 原理图和 PCB、测量计划、热像、开关波形及传导结果，是本轮找到的跨功能实测资料较完整的一套。可用于核对测量方法和后续六层板兼容性。

- [A 版原理图](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/05_HW_design/SEPIC-A2/SEPIC-A.kicad_sch) · [A 版 PCB](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/05_HW_design/SEPIC-A2/SEPIC-A.kicad_pcb) · [B 版原理图](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/05_HW_design/SEPIC-B/SEPIC-B.kicad_sch) · [B 版 PCB](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/05_HW_design/SEPIC-B/SEPIC-B.kicad_pcb)
- [原始报告](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/01_Documents/EMC_Design_Rules_Validation.pdf) · [测量计划](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/01_Documents/MEASUREMENTS/Measurement_plan.xlsx) · [相关性计算](https://github.com/KardosMilan/EMC_Design_Rules_Validation/blob/36c925c93a672a5c4ea33a85211286fad382ccfd/01_Documents/MEASUREMENTS/Correlation_calculation.xlsx)

| 核对项 | 原始位置与可见数据 | 可以验证的内容 |
|---|---|---|
| 温升 T11 | PDF 第 40～41 页，图 26、27。13.5 V、50 Ω，预热 30 min。热像十字点 A 为 52.9 ℃，B 为 50.6 ℃ | 同一物理测点配准、单位和读数。两图色标不同，十字点并非已确认的全板最高温或芯片结温 |
| 开关与阶跃 T14、T15 | PDF 第 72～73 页，图 61～64、表 17～18。恒载用 13.5 V、50 Ω，约 11 V、0.22 A。100 ns/格的开关截图中 CH2 为 Vds，CH3 为 Vgs | CH1 为输出电流，不能代替 Ids 积分开关能量。另有 1 A 负载阶跃，时基与通道按各自图例。不能将恒载截图当成双脉冲记录 |
| 传导 T23 | 测量计划 `CEV!A6:G30`，A 为第 7～18 行，B 为第 19～30 行。分别核对裸板 NH、带壳 HO 和外壳接地 GH，区分正线、负线、共模和差模 | 按 PDF 第 85～86 页表 29 等原表的工况、频段、RBW、检波方式提取读数。以下为 NH 样例，按频段比较最大读数 |

| NH 频段 | RBW | A 平均 / 峰值（dBµV） | B 平均 / 峰值（dBµV） | B−A 平均 / 峰值（dB） |
|---|---:|---:|---:|---:|
| 26～28 MHz | 9 kHz | 43.2 / 43.9 | 38.3 / 39.1 | −4.9 / −4.8 |
| 30～54 MHz | 120 kHz | 46.1 / 47.7 | 42.3 / 43.7 | −3.8 / −4.0 |

这些是频段汇总，缺少逐频复数时无法反推模式分解或完整频谱。A/B 同时改变了多个设计因素，未隔离单一因素的贡献。没有找到足以覆盖四线压降、同步双脉冲能量、全程热曲线与端口阻抗的同板记录。

**导入核对**　两板均为 KiCad 8、六个铜层，每层 35 µm。当前 `pcb inspect` 在两份原件上均返回 `pcb.invalid_field`。末尾名为 `dielectric 6` 的条目实际类型为底层丝印，厚度 0，需按类型识别。首版范围为双层和四层，扩展时要另验六层跨层连接和叠层尺寸。复查 B 版要区分 GNDREF、GND 和 GNDH。禁止删除真实铜层或虚构厚度来绕过检查。

**复取与使用**　固定提交 `36c925c93a672a5c4ea33a85211286fad382ccfd`。作者保留权利，仅说明供展示其作品和参考。2026-12-25（UTC）核对的 12 份原件暂存于本机 `target/pcb/references/SEPIC-36c925c/`，目录可能随构建清理。仓库只记录出处和读数，不把原件加入测试包或产品。复取后核对以下 SHA-256。

| 原件 | SHA-256 |
|---|---|
| SEPIC-A.kicad_pcb | `CFC8D3E71C9618C7C1A23990FB84DDEC1D9A0FBF0B1073BC199575755591B4CD` |
| SEPIC-B.kicad_pcb | `C343BF99728B916C4227306CC49886EA4D917E015DCCA5836A8EEA8CF0721B44` |
| EMC_Design_Rules_Validation.pdf | `2D53A904682B07FCB8CC8D102FCB2ECE75FD945ED8A44423D9B2CEE443333B20` |
| Measurement_plan.xlsx | `DE48CD789C38E22EB073E79FEF934FFAA952630E25B999A85CFA84D8E2C654B4` |

<a id="measurements"></a>
## 5　把 EKA 补成同板实测验收工程

首先锁定一块样品的序列号、板厂批次、制板文件、贴装版本、返修、器件料号、固件与控制参数。每次测试登记环境、连接照片、激励和探头位置。布局副本若要声明硬件改进，须有对应修订的实物。下表按同板测量可复用的先后顺序排列。

| 验收项 | 要补齐的记录 | 判定与阻断条件 |
|---|---|---|
| V17、V18 直流 | 叠层与孔铜证明、成品内径、铜厚、温度、三对端口的四线原始电流及电压、正反向和零点记录 | 复算实际几何，固定注流面、取样点和并联路径。先判 V17，再按实测误差判 V18。单只孔的假设值只用于敏感性分析 |
| T06、V28 整机与稳态热 | 输入与输出同步功率、控制参数、环境、风速、姿态、测点照片、发射率、热电偶序列和达到稳态的依据 | 用同一功率窗口复核效率和总损耗，逐点对照板面和壳温。缺器件热路或独立结温读数时单列缺项 |
| V40 寄生及开关 | 对应器件与驱动、独立双脉冲测试连接、同步 Vds、Vgs、Ids、Vsw、探头延时和带宽、温度与积分窗 | 先对齐时间与参考地，再逐项核对过冲、振铃和能量。双脉冲若使用独立试验夹具，必须单独提取夹具寄生并说明与板上回路差异 |
| V50 热循环 | 与实际负载同步的输入输出功率、温度、传感器响应、采样间隔和冷却时间序列 | 保留实际负载边沿及缺样。检查峰值、到峰时间、温升和冷却时间常数。不得将稳态热像补插成时间序列 |
| V62 电源 | J4 端口的偏置、参考面、校准与去嵌、端接、原始 S 或复数 Z 数据、同步负载电流和输出电压 | 复数阻抗、谐振、阶跃跌落及恢复时间分别比较。低阻测量须保留夹具残余阻抗和底噪 |
| V62 传导 | J1 两线 LISN、线缆、回流、滤波状态、接收机设置、正负线原始读数、相干数据或独立模式测量 | 同一频段、RBW、探测端和检波器分别判定。缺相位且没有独立模式测量时仅判两线幅值。保留修正前后数据 |

**记录格式**　每行至少包含工况 ID、板号、模型摘要、位号或坐标、参考面、物理量、单位、采样时刻或频率、参考值、计算值、绝对误差、不确定度、预设允许偏差、结论和原始附件。仪器误差、重复性和数值误差分别记录。若采用保守误差界 U 和门限 L，试验前约定 `绝对误差 + U ≤ L` 为通过，`绝对误差 − U > L` 为失败，其余保持待验证。不得看完结果再扩大门限。

最终验收时，先在同一套 EKA 工程重放五版流程，再查看各算法的独立基准记录，最后核签本板各项实测。这样可以逐项回答哪些功能已可操作、哪些数值已有独立依据、哪些结论还需补测。
