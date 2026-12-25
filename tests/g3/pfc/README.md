# V10 · 四路门极闭环联算样例

在仓库根目录用 Release 版 `ddea g3-pfc tests/g3/pfc/warm.json` 运行。另有 [冷启动](cold.json)与[跨零封波](fault.json)。命令向标准输出返回单份 JSON，不写回配置，不生成正式运行记录。输出包含全部 10,000 拍，建议重定向至新文件。

## 工况与时序

- `format` 为 `ddea.g3-pfc/1`。`load_ohm` 为负载电阻，三份样例均为 160 Ω。`start` 取 `cold` 或 `warm`；可选 `fault` 为记录窗口内从零编号的 `[起拍, 结束拍)`。输入无自定义电流、母线或占空比序列。
- [联合推进](../../../crates/cli/src/bin/host/g3_pfc/engine.rs)从 0 A、0 V 启动。230 V RMS、50 Hz 正弦源，每 20 µs 读取当拍起点的有符号电感电流与母线电压；正负零按半周序号给定。控制器为 [C4 PfcDrive](../../../crates/control/src/pfc_replay.rs)，电压 PI 固定偏置为标称功率平衡小根 6.1899837546 A。PLL 未锁定或故障时双环冻结、四管封波，功率级仍可经二极管整流。故障在周期边界采样，解除后重新执行 200 ns 死区。
- [功率级](../../../crates/kernel/src/pfc_plant/driven.rs)只消费 C4 输出的四路实际电平，不从 `duty` 再生成脉冲。每个候选拍在联合快照副本上推进，整拍成功后才提交。`replay.split_at` 是重放时重新复制快照的相对拍号，`replay.rejected_at` 是主动丢弃完整候选解并重试的相对拍号。只有每拍采样、PLL、双环、门极及功率级结果均与连续运行相等，才返回 `replay.identical=true`。这是进程内续算，不是跨进程存档。
- 暖态从零起算，最多预热 80 个工频周期。连续 3 个周期全程无封波、同相位首尾电流差不超过 5 mA、母线电压差不超过 20 mV、每周期母线采样均值离 400 V 不超过 0.5 V 后才取快照。`stability.warmup` 与 `stability.window` 逐工频周期给出判据结果。无故障暖窗要求全部 10 个记录周期继续满足判据，否则报错，不输出不稳定的 THD。

## 独立复算口径

| 位置 | 字段含义 |
|---|---|
| 顶层 | `design` 为解析后的工况；`pll`、`loops`、`pwm` 为生效参数。`first_tick` 是绝对首拍；`periods`、`duration_ns` 是窗口拍数和时长；`locked_periods`、`blocked_periods` 分别统计锁相及封波拍数，已锁相但保护封波的拍可同时计入。 |
| `stability` | `consecutive_lines` 为预热要求的连续周期数。`max_delta_a`、`max_delta_v`、`max_mean_error_v` 是三项绝对误差上限。每行 `first_tick` 为绝对周期起拍，`delta_a`、`delta_v` 为末减初的有符号差，`mean_bus_v` 为 1,000 个起点采样的算术平均，`stable` 为本周期联合判定。 |
| `trace[k]` | `sample` 为本拍读入值，`pll` 为锁相估计，`control` 包含同拍可见峰值 `peak_a`、外环最新发布 `published_peak_a`、参考 `reference_a` 和调制前储能命令 `duty`。`gates` 为调制器输入、状态和四路实际电平。`peak_abs_current_a` 取接受步端点的电流绝对值最大值，含本拍起点。 |
| `trace[k]` 与 `solver` | 前者为逐拍数、后者为窗口合计。`commutations` 为四路门极组原子更新次数，`accepted`、`rejected` 为接受和拒绝子步数，`roots` 为电流到零或从截止恢复导通的自然事件定位次数，`requests`、`factorizations` 为 LU 请求和分解次数，当前显式解法均为零。 |

- `trace[k].sample.tick = first_tick + k`，`gates.segments` 为绝对 ns 半开区间，含死区和封波段。`end` 是该拍末态，应与下一拍 `sample` 的电流和母线电压一致。顶层 `zero_crossings` 统计输入电压极性变化；逐拍及 `solver.zero_crossings` 统计电感电流到零，二者含义不同。
- `mean_current_a` 为该拍有符号电流积分除以周期，不是起点瞬时采样、参考正弦或端点算术平均。仅对无故障暖窗计算 `thd`；冷启动和故障窗均为 `null`。用 50 kHz 的 10,000 个单元均值去直流后，在 50 Hz 及其整数倍做 DFT，峰值取模后乘 `2/10000`。`harmonic_peaks_a` 从第 2 次依次排列到第 40 次，平方和开根再除以 `fundamental_peak_a` 得 `ratio`，不是百分数。
- 分别求和 `input_j`、`output_j`、`loss_j`、`stored_delta_j`，核对 `energy`。储能可按首末状态的 `½·0.001·i² + ½·0.00068·v²` 之差再算。差额为输入减输出、损耗和储能增量。损耗只含 0.35 Ω 串联电阻，不含开关损耗或二极管压降；零态直投无预充、无浪涌限制，不代表硬件安全工况。
- `solver` 只统计记录窗口的一次连续求解，不含预热和重放。分段 RK4 整步上限 500 ns，非 N4 自适应 LU 路径；主动丢弃重放候选拍不计入 `solver.rejected`。该命令验证联算，不替代批量、正式记录或 UI 三档性能验收。

定向回归：`cargo test --release --locked -p ddea-cli --bin ddea g3_pfc`，含已知三次谐波、带外谐波排除及 144 Ω / 176 Ω 负载扰动对照。
