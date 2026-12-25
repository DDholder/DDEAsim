# PCB 仿真测试资料

按[总体计划第 7.4 节](../../docs/PCB%20仿真总体设计与实施计划.md#reference-cases)判定。先验证输入资料，再运行对应的模型。原始资料保留作者语言、文件名和许可声明，工程请在工作副本中打开，避免 KiCad 自动保存改动冻结版本。

| 用例 | 本地入口 | 参考依据 |
|---|---|---|
| PCB-T01 | [50 mm 铜条参数](analytical/strip_50mm.json) | 独立解析解，供组装网格和比较读数使用。JSON 为试片说明，不作为产品工程协议 |
| PCB-T02 | [padne 工程](padne-acab836/tests/kicad/long_trace_current/long_trace_current.kicad_pro) · [上游条件与来源](测试说明.md) | KiCad 8 的 1 A 软件回归。原始文件无闭合板框，按 T02 指定坐标在副本补框 |
| PCB-T03、T04 | [EKA 工程](EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pro) · [PCB](EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb) · [端口说明](测试说明.md) | KiCad 9 四层板，真实几何和指定铜路径。孔铜工艺值和路径压降实测待补 |
| PCB-T05、T06 | [可运行原理图](studies/eka-buck.md) · [主图](EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_sch) · [原始工作簿](EKA-Buck-ab8d1e7/plots/Sprawnosc.xlsx) · [21 点 CSV](Buck负载实测.csv) · [实施报告](EKA-Buck-ab8d1e7/Raport%20Wdro%C5%BCeniowy.pdf) | 双相电路模型和整机实测，分开判定时序、输出电压与效率 |
| PCB-T07 | [TI PMP31365 原件清单与工况](ti-pmp31365/README.md) | Altium 设计、ODB++ 制造数据、厂商波形。六个原件仅保留在本机，其他工作区须从表中官方链接复取 |
| PCB-T08～T11、T16～T19 | [热试片与双向电热](thermal/README.md) | 热阻、能量、温升、瞬态和断点恢复 |
| PCB-T12～T15 | [寄生、双脉冲与通用短窗](parasitics/README.md) | 三份真实提取记录、独立参考、L1 初态及事件 |
| PCB-T20～T23 | [三档试片与公开一端口实测](pi-emi/README.md) · [阻抗和阶跃](../../crates/pcb/tests/pi.rs) · [传导与接收机](../../crates/pcb/tests/emi.rs) | 多端口、反谐振、线性阶跃、滤波、同步取样及检波 |
| 五版复算及硬件缺项 | [离线演示](离线演示.md) · [测量工具](measurements/README.md) · [验收记录](../../docs/PCB%20仿真实施记录与验收证据.md) | 同一 EKA 工程执行、归档和异地复算。实测按板号、仪器与工况单列 |

## 离线校验

在仓库根目录运行以下命令，使用 Python 3 标准库，不联网、不写文件。第一条覆盖 23 个基础文件，第二条再检查 6 个 TI 原件和两份 ZIP 的内容完整性。

```powershell
python -B -X utf8 tests/pcb/verify.py
python -B -X utf8 tests/pcb/verify.py --with-ti
```

[校验脚本](verify.py)按 [SHA256SUMS](SHA256SUMS) 核对字节，独立计算 T01 四个解析量，并将 CSV 与工作簿的 21 行逐项比对。输出电压按 V 解读，详见[数据说明](测试说明.md)。校验成功只证明参考输入一致，不产生仿真通过记录。缺少 TI 文件时基础检查仍可用，T07 保持待验证。

## 版本与运行记录

- EKA 和 padne 的完整提交号、许可及引用链接见[测试说明](测试说明.md)。两个目录只选取设计与测试所需的原件。TI 的使用说明随原件保留。发行包只包含 [PCB 白名单](../../packaging/pcb_assets.py)中的演示资料，排除 TI 原件、外部求解器和用户结果。
- 运行输出、补框副本、转换结果和故障注入样例放在独立工作目录，例如 `target/pcb/<运行ID>/`。保留源摘要、派生差异、端口、材料、测点、网格与判定。
- 摘要不符时先查看来源、版本和文件换行。升级资料需同步复核坐标、网络、数值和验收口径，记录新版本后再更新清单。
