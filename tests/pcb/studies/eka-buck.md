# EKA 双相 Buck 等效原理图

[打开电路文件](eka-buck.ddec) · [原始主图](../EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_sch) · [功率级分图](../EKA-Buck-ab8d1e7/KiCad/MCU_PSU/buck_stage.kicad_sch) · [原始四层板](../EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb)

## 在电路与 PCB 之间定位

1. 在 DDEAsim 的「电路」页打开 `eka-buck.ddec`。工作树中的目录是 `tests/pcb/studies`，便携包中是 `fixtures/pcb/studies`。工程名应为 `eka-buck-2phase`。
2. 切换到「PCB 仿真」，单击「打开 EKA」。在顶层焊盘过滤框输入 `Q101.`，选中一个焊盘，检查右侧位号、引脚和原理图实例路径。单击「定位到电路 · Q101」，打开「属性」核对选中元件为 Q101。
3. 关闭属性，在电路画布选择另一相的 L201。回到「PCB 仿真」，单击「定位电路选择 · L201」。右侧焊盘应属于 L201。电路关联以唯一位号为准，返回时不要求匹配上次的引脚。检查具体焊盘时请同时核对引脚号和铜面原始 ID。

## 等效范围

本例依据 EKA 同一版本的功率级手工搭建，保留 15 个可往返定位的位号。完整接线、封装和同号焊盘以原始 KiCad 工程为准。表中电源与负载表示接在端子外部的设备，电容组由组内首个元件代表示意。

| 对应位号 | 电路模型 | 参数与方向 |
| --- | --- | --- |
| J1、J4 | 理想直流输入、外部电阻负载 | J1.1 输入 24 V，经 F1 至 VIN，等效时将保险丝视为短路。J4.2 接 OUT，负载 6 Ω。J1.2 与 J4.1 共地 |
| Q101、Q102 和 Q201、Q202 | 两组同步半桥 | 每相前者为高侧，后者为低侧。开关节点为 HS1、HS2 |
| R103、R203 | 低侧采样电阻 | 各 10 mΩ，从 SENSE1、SENSE2 回地 |
| L101、L201 | 两相滤波电感 | 各 22 µH，电流正向从开关节点流向 OUT |
| C103、C203 | 各代表同相三只 10 µF 并联 | 每组 30 µF，假设组 ESR 为 5 mΩ |
| C106、C206、C10 | 前两组各代表同相三只 22 µF 并联，C10 单独建模 | 66 µF × 2 + 100 µF，共 232 µF。两组 ESR 各假设为 3 mΩ，C10 假设为 10 mΩ |

画布的 G 端没有外接驱动线。四路门极由通用 L1 的 `experiment.drives` 直接驱动。两相均为 250 kHz、50% 占空比，第二相 `phase=0.5`，对应 180° 或 2 µs。各低侧驱动与本相高侧互补，死区为零。输入、输出电容预置 24 V、12 V。两相电感预置 1 ∓ 6/11 A，对应理想三角波的谷值和峰值。

本工况用于验证双相开环接线、时序、量级及位号关联。它省略 MCU、驱动器、控制环、板级寄生及热反馈，不能作为实板上电、死区、效率或纹波的实测依据。PCB 工作台的双相联算有独立时钟与控制设置，两个模型不要求逐点重合。开环重放示例仍使用 `parasitics/eka-l1.ddec` 和对应的单相窗口映射。

## 复核波形

在便携包根目录运行以下 PowerShell 命令。在开发工作树中，将前两个路径分别改为 `.\target\release\ddea.exe` 和 `.\tests\pcb\studies\eka-buck.ddec`。

```powershell
$cli = '.\runtime\ddea.exe'
$entry = '.\fixtures\pcb\studies\eka-buck.ddec'
$out = Join-Path $env:TEMP ('EKA-L1-' + [guid]::NewGuid().ToString('N'))
& $cli compile $entry --target L1 --explain
& $cli run $entry --out $out
```

运行 80 µs，最大步长 50 ns，每 100 ns 采样一次，含终点共 801 帧。取前 800 帧计算整周期均值，避免重复计入周期边界。

| 检查项 | CLI 参考值 | 验收标准 |
| --- | --- | --- |
| 高侧驱动 hi1、hi2 | 第一相先高，第二相先低 | 每周期共 40 点，每 20 点互换。lo1、lo2 逐点与本相高侧互补 |
| OUT 对地电压均值 | 11.9982 V | 12 V ± 0.02 V |
| L101、L201 电流均值 | 0.9929 A、0.9925 A | 每相 1 A ± 0.02 A |
| 末周期两相电流峰峰值 | 均约 1.091 A | 每相在理想斜坡值 (24 − 12) V × 2 µs / 22 µH 的 ± 0.01 A 内 |

工作树专项回归命令为 `python -B crates/desktop/tests/webview2_pcb.py WebView2Pcb.test_schematic`，对同一份电路副本执行 CLI 波形检查及桌面位号双向定位。
