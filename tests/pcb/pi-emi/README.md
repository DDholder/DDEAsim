# T20～T23 电源与传导对照

在工作树根目录运行以下命令。仅需 Python 3 标准库和本地发行版 CLI。将 `--out` 指向新目录，便于保留输入、报告和原始数据。

```powershell
python -B -X utf8 tests/pcb/pi-emi/check.py --cli target/release/ddea.exe --out target/pcb/电源试片
```

[脚本](check.py)共启动 15 次独立计算并逐项重开。运行时沿用 EKA 工程存储工况。试片计算用自定义网络或合成电压，不能当作 EKA 的实测数据。完整 T23 走[同板离线演示](../离线演示.md)，另有 [SEPIC 频段汇总](../../../docs/PCB%20仿真公开基准与数据对照.md#sepic)供不同带宽的读数口径复核。

## 解析与合成基准

- **T20**　串联 20 mΩ、10 nH、100 nF，允许跌落 50 mV、电流增量 2 A。每十倍频初始 8、32、128 点，实际加密到 93、137、392 点。三档谷频均约 5.032921 MHz、谷值 20 mΩ，目标 25 mΩ。
- **T21**　两个串联支路并联，各有 1 mΩ、1 nH，电容分别为 10 µF、0.1 µF。从理想导纳零点左右各扩 500 kHz，每 10 Hz 独立计算一次复阻抗。三档求解实际 166、209、460 点，有限 ESR 下的峰约 11.308968 MHz、2.42673 Ω。理想奇点和有损峰值的判定分开。
- **T22**　同步 1 MHz、两线各 1 mV RMS，8.192 MHz 采样、1 ms 记录，RBW 20 kHz、驻留 1 ms，步进 10、5、2.5 kHz。三档同相共模峰值均为 60 dBµV，反相差模平均值均为 66.0206 dBµV。检查抵消项不超过 1 nV。
- 逐频复阻抗数值容差为 `1e-12 Ω + 1e-8 × |Z参考|`。峰频相对误差上限 1%，峰高 3%，谷值 1%。合成电压读数误差上限 0.1 dB。更多反例见 [多端口与阶跃](../../../crates/pcb/tests/pi.rs)和[接收机](../../../crates/pcb/tests/emi.rs)。

## T20 公开一端口数据

[原始数据集 v1](https://doi.org/10.5281/zenodo.23259842)由 Ismail Aouichak、Jean-Charles Le Bunetel、Yves Raingeaud、Yannick Kergosien、Frédéric Rayar 发布于 Zenodo。原题为 *Broadband impedance measurements of passive components for converter EMI modelling*，采用 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 许可。2026-12-25（UTC）从 [压缩包](https://zenodo.org/records/23259842/files/Impedance%20measurements.zip?download=1) 取出 [L4RI.S1P](L4RI.S1P)，保留全部 801 点及原始字节，文件未修改。运行时截频和拟合均属本项目的派生计算。

| 文件 | SHA-256 |
|---|---|
| Impedance measurements.zip | `85c8e2d5e6412130ac6a94d1a88703a490e9d135b06d8b667ea132457c987ffd` |
| Impedance measurements/L4RI.S1P | `7ff73693b9b1fd9d0c3b80bd88fc929a61300420cfe4525ab1e4efc1399d38d8` |

Agilent E5071C，注释为 S22、SOLT1 开启。逐行频率为 Hz，反射系数以实虚部给出，参考阻抗 50 Ω，按 `Z=50(1+Γ)/(1−Γ)` 还原。只在 1～10 MHz 的单个十倍频内用串联 RL 近似。原文件点序号从 0 起，98 个偶数点分别取实部中位数和虚部除以角频率的中位数，得到约 0.984370 Ω、1.591933 µH。98 个奇数点单独评价，按频率线性插值求解得到的复阻抗。三档相对误差中位数 1.2241%，最大 5.2719%。脚本用 2% 和 6% 记录本版本的回归上限，这两个界值是在建立基线后确定的。器件型号、夹具残余、直流偏置和温度未知，不外推到其他频带或其他板卡。

压缩包内没有独立 CSV。另查 `C23(100nF).mat`，频率向量从 40 Hz 到 110 MHz 等间隔，第二点 137539.95 Hz，与 `config.txt` 的对数扫频说明不一致。未将该列当作有效的实测频轴，也未按文件序号把不同仪器的器件配对。
