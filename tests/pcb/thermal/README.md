# PCB 稳态与瞬态热验证

[实施计划第 10 节](../../../docs/PCB%20仿真总体设计与实施计划.md#thermal-steady)与[第 12 节](../../../docs/PCB%20仿真总体设计与实施计划.md#thermal-transient)对应的热内核用例在 [thermal.rs](../../../crates/pcb/tests/thermal.rs)。[T11 热源表](t11.json)和 [T19 双向负载循环](t19.json)是可直接传给 `ddea pcb analyze --settings` 的设置。两者以同一 [EKA 四层板](../EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb)和回流路径为基准。演示热材料、换热系数、封装热阻、热容和器件损耗均是项目假设，未经同板校准。

## 复现

从工作树根目录执行。定向 Rust 测试使用 Release，包含一次 EKA 原板直流求解和一次 300 s 全板电热反馈。没有 KiCad 安装依赖。

```powershell
cargo test --release --locked -p ddea-pcb --test thermal -- --nocapture
```

已构建 CLI 时，下列步骤使用新目录并保留上游记录。运行 T11 或 T19 时省略 `--copper` 可复核纯器件功耗，报告会明确未计板铜及孔铜。预检命令只估计网格，不生成温度结果。

```powershell
$exe = '.\target\release\ddea.exe'
$root = Join-Path 'target/pcb' ('thermal-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root -ErrorAction Stop | Out-Null
& $exe pcb plan eka --settings tests/pcb/thermal/t11.json
& $exe pcb run tests/pcb/studies/t04-gnd-a.json --out "$root/dc" --progress
if ($LASTEXITCODE -ne 0) { throw '回流记录失败' }
foreach ($case in 't11','t19') {
    & $exe pcb analyze eka --settings "tests/pcb/thermal/$case.json" --copper "$root/dc" --out "$root/$case" --progress
    if ($LASTEXITCODE -ne 0) { throw "热分析失败 $case" }
    & $exe pcb verify "$root/$case"
    if ($LASTEXITCODE -ne 0) { throw "归档核对失败 $case" }
}
```

## 试片与判据

| 用例 | 独立输入和物理量 | 通过条件 |
|---|---|---|
| T08 | 环境或定温面 25 ℃，1 W 经 10 K/W，或经 0.01 m²、10 W/(m²·K) 的对流面 | 热端 35 ± 0.1 ℃，换热系数加倍后温升为 5 ± 0.1 K。全绝热稳态和同面冲突须拒绝 |
| T09 | 长 1.6 mm、成品内径 0.3 mm、镀铜 20 µm，导热率 400 W/(m·K) | 按圆环截面计算单孔 198.9437 K/W。相同孔并联减半，两项误差各 ≤ 1%。仅留介质时无孔铜热导 |
| T10 | [NAFEMS P18 T4](https://docs.coreform.com/cifa/latest/verification-manual/problems/heat_transfer/steady_state/nafems-p18-t4/nafems-p18-t4.html) 板宽 0.6 m、高 1 m、厚 0.05 m，导热率 52 W/(m·K)。下边 100 ℃，左边和前后绝热，上边与右边向 0 ℃ 环境对流，h=750 W/(m²·K) | 网格 30×50、60×100、120×200。固定 E 点 (0.6, 0.2) m 为 18.3 ± 0.5 ℃，末两档变化 ≤ 0.5 K。另用 T01 铜条向非重合网格投影，积分 0.491428571 W，相对差 ≤ 10⁻⁶ |
| T11 | EKA 稳态，板正反面 10 W/(m²·K)，板边绝热，25 ℃。8 个器件合计 2.92 W。另加一份经验证的冻结铜损 | 网格目标边长 3、1.5、0.75 mm。最高板温、平均温度及器件测点末两档最大变化 ≤ 0.5 K。能量残差 ≤ 输入功率的 0.1% 加 1 µW。只将上下换热系数改为 20 时热点应降温 |
| T16 | 2 W、5 K/W、4 J/K、25 ℃，20 s 后断电 | 20 s 时 31.3212 ± 0.1 ℃，极限 35 ℃。再经 20 s 后剩余温升比例 1/e，绝对误差 ≤ 0.01。用 ΔT/P 对照解析瞬态热阻抗，误差 ≤ 1% |
| T17 | [NAFEMS P18 T3](https://docs.coreform.com/cifa/latest/verification-manual/problems/heat_transfer/transient/nafems-p18-t3/nafems-p18-t3.html) 的 0.1 m 杆，导热率 35 W/(m·K)、密度 7200 kg/m³、比热 440.5 J/(kg·K)，侧面绝热。初温与 A 端 0 ℃，B 端 100 sin(πt/40) ℃ | 固定 800 步，以 25、50、100 段做空间复核。固定 100 段，以 400、800、1600 步做时间复核。距 A 端 0.08 m 处、32 s 时 36.60 ± 0.5 ℃，末档变化 ≤ 0.2 K |
| T18 | 10 A、10 mΩ、10 K/W，温度系数 0.004/K。另测横向分温的铜条、双相不对称电阻和双向拒步 | 稳态温升 10.4167 ± 0.05 K。热反馈分母非正时拒绝稳定解。等宽 20、45 ℃ 两道铜条等效电阻应为 R₀×2/(1+1/1.1) |
| T19 | EKA 0～60 s 为 2 A，60～180 s 为 8 A，180～300 s 为 2 A。分别关闭反馈、打开反馈、温度系数归零、减半热步长及断点续算 | 恢复后的提交序号一致，峰温差 ≤ 0.01 K、累计能量相对差 ≤ 0.01%。减半步长的峰温差 ≤ 0.5 K、能量差 ≤ 1%。关闭温变项后两模式温差 ≤ 0.05 K。保留逐窗和累计热量收支 |

两项 NAFEMS 试片从公开尺寸独立组装节点控制体，手册目标不参与求解。验证程序在固定温度节点计算反力，包含边界主动供热。板级有限体积几何与传热网络另由 T10、T11、T18、T19 交叉核对。

## 看懂运行记录

- `result.json` 的 `levels` 是稳态三档结果，`cells` 是最细档板温、升温和热流。孔壁使用成品内径与单侧孔铜厚度。介质体积扣除孔壁，板内全部未激励铜保留。阻焊开窗按焊盘并集估算。面内热导采用单元等效物性，过小的铜隙和局部接触应加密复核。
- `mappings` 分层、孔段及器件记录输入与投影功率，`weights` 为热格号和功率权重。封装存在时，权重表示壳体到安装区的接触分配。无结壳热路时没有结温读数，不能把板温当作结温。T04 三份独立注流不能直接相加。
- `transient.history` 为已接受时间步。窗口给出发热、储热、散热、残差、拒步数、器件功率和温度。`electrical` 记录相电流、相 RMS、温变电阻、选段压降和周期计数。`frames` 按 `cells` 顺序保存 0、20、60、120、180、240、300 s 的板温场。全程峰温包括封装节点，可能高于各帧的最高板温。
- 负载按外部指定总电流。双相周期平均模型以导通占比、电感、导通电阻及每周期开关能量计算发热。在相同驱动下求解电感差模电流，按时间窗积分电流平方，热步重试从原电气状态重算。开关能量按每相参考电流的比例变化。板铜使用冻结直流等电位的 64 段降阶，在每段内按局部温度更新电导和分流。本模型用于热时间尺度，未复现开关纹波、控制限流和完整温变电场，不能替代双脉冲或 L1 闭环验收。
- 复现 V47 时，在 T19 参数副本的 `settings` 加入 `"continuation":{"stopS":60}`，将输出 `transient.checkpoint` 原样作为同一输入的 `settings.continuation.resume`，移除 `stopS` 后续算。暂停记录的 `finished` 为假，禁止参与整周期排序。板、功率、热表、负载或积分设置变化时拒绝恢复。校验和检测意外更改，无来源认证作用。
- 复现单向模式时将 `settings.transient.feedback` 改为 `false`。已提交功率重放还要移除 `phaseDrive`，在 `committedLosses` 按位号登记来源 `runId`、`inputDigest`、`includesSwitching`、分段连续功率 `continuous` 和事件 `events`。连续记录从零到终止时间完整覆盖。离散事件按左开右闭分配，零时刻计入首窗。已含开关损耗的积分记录不能再次添加开关能量。

V28、V50 的测温误差预算和实测验收见[同板补测清单](../../../docs/PCB%20仿真公开基准与数据对照.md#measurements)。真实板的工艺、热材料和同步温度序列缺失时保持待验证。
