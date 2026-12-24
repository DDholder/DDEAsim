# DDEAsim 数值内核（N1 / N2）

`ddea_kernel` 是无界面的 C++20 静态库，接收内存电路。N1 负责固定模式线性求解；N2 在其上处理开关、换流和固定门极表。单独的 `ddea_kernel_project` 适配 P1 冻结工程。范围见[数值内核设计](../../docs/06_数值内核详细设计.md)及 [V01、V02 验收规范](../../docs/05_验收规范.md)。

## 独立构建

在仓库根目录、VS 2022 x64 开发者命令行中执行（CMake ≥ 3.24、Ninja）：

```sh
cmake -S libs/kernel -B build/kernel -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build/kernel
ctest --test-dir build/kernel --output-on-failure
ctest --test-dir build/kernel -R kernel.v01 -V
```

优先使用已安装的 Eigen 3.4；没有时自动下载并核验 3.4.0 源码包，只使用头文件。离线配置可传 `-DFETCHCONTENT_SOURCE_DIR_EIGEN=<已解压的绝对路径>`（该目录包含 `Eigen/Core`），或传 `-DEigen3_DIR=<配置文件所在目录>`。也可从仓库根工程链接 `ddea_kernel`。

## N2 工程输入与复跑

从**仓库根**配置才会同时构建平台适配器、工程输入测试和 V02。独立构建仍不依赖 JSON。平台的离线依赖见 [P1 说明](../platform/README.md)。

```sh
cmake -S . -B build/n2 -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build/n2
ctest --test-dir build/n2 --output-on-failure
ctest --test-dir build/n2 -R kernel.v02 -V
```

1. 使用平台 `prepare_project` 生成冻结输入，确认诊断为空，再将快照及工程根目录交给 `network_from_snapshot`。模型使用与校验摘要相同的字节，资源变化或缺少受限资源授权即退出。仅接受单工程 R/L/C、常量 Voltage/Current、Switch/Mosfet/Diode；不执行 `experiment`、脚本或用户代码。省略储能初值时按零处理。无量纲标量输入端口的 ID 是驱动名。
2. [V02 工程](../../tests/kernel/fixtures/v02.ddec)把输出钳在 12 V，区别于带输出电容和电阻负载的 P1 样例。[理想模型](../../tests/kernel/fixtures/ideal.json)用零导通电阻、零关断电导、零压降。`Switch` 无体二极管，`Mosfet` 的沟道可双向导通，关断后体二极管方向为 n→p，独立 `Diode` 为 p→n。`Observation.current` 始终以 p→n 为正。
3. [回放向量](../../tests/kernel/fixtures/v02-vectors.json)以整数 tick 记录两组门极和事件左右值；初值为零，电流斜率为 `(Vsw−12)/100 µH`。续流模式的 8 µs 仅属于期望结果，不是预约输入。同步模式经过零点不停步。该文件是测试输入与解析参考，不是平台记录格式。

`resolve` 固定门极和储能，若割集无解则在预算内尝试相邻二极管组合；检测重复组合，不靠添加寄生元件或推迟时间脱困。`locate_step` 按方向检查阶段与细分区间，用电容电压、电感电流的 Hermite 插值重求代数量，在括区间内用带二分保护的 Illinois 法预测。再用两半步试算核对，若插值不满足理想约束则直接用重积分探针。只在根处通过误差与残差复核后返回事件。细分与极值搜索不保证发现任意高频脉冲，调用方仍须按激励带宽限制步长。

`run_switching` 接收网络、固定边沿表、终点 tick 和稳定帧接收器。初始帧从序号 1 开始，同一 `(tick,id)` 的重复投递只生效一次，内容冲突在启动前拒绝。之后按 tick、优先级（小值在先）、ID 推进；同刻每次改变驱动都要能求出一致右值，互补桥臂应先关再开。每个接受点只发布一帧，保留事件左值、右值、根 ID 和模式尝试序列。试步、拒步、未稳定的换流都不调用接收器。这里没有真实固件、闭环或平台运行调度，不能用 P1 命令行的测试执行器替代数值验收。

### 闭环增量推进

`<ddea/kernel/transient.hpp>` 中的 `Transient` 独占网络及 LU 缓存。初始门极全低；`sample()` 返回当前稳定右值。`advance(t, gates)` 在当前位置一次性施加完整驱动向量（缺省为低），再推进到绝对秒数 `t`。相同时刻可仅改变门极。`set_resistance(id, ohms)` 仅接受网络中的电阻及有限正阻值，按当前门极和原储能重求代数量。一次调用若失败，不提交该调用的任何状态或事件；求解器工作量仍计入统计。

内部沿用固定门极表的误差控制、根定位和模式求解。常值源、约束满秩且整个区间的状态变化上界小于全部换流裕量时，可略过细分探针，仍做两半步误差和终点裕量复核。时变激励、病态或不能排除过零时走完整搜索。`max_steps` 限制单次调用的内部步数；累计 `frames` 为初态加接受步数，`edges` 为实际翻转的驱动数，不计负载变更。独立构建后运行 `build/kernel/kernel_transient_test --long` 可复测带载 Buck 的 20 万次 100 ns 采样与推进。

### V02 实测（MSVC 19.44，Release）

| 模式 | 4 µs 峰值 | 自然关断 | 10 µs 电流 |
|---|---:|---:|---:|
| 理想续流 | 0.48 A | 8 µs | 0 A |
| 理想同步 | 0.48 A | 不关断 | −0.24 A |
| 有限续流 | 0.479904014 A | 7.778057979 µs | 0 A |
| 有限同步 | 0.479904014 A | 不关断 | −0.240167888 A |

有限模型的导通电阻均为 10 mΩ，体管压降 0.7 V，分段验算取关断电导为零。每段解 `L di/dt = U − Ri`，导通、续流、同步的 U 分别为 12、−12.7、−12 V。另设低侧关断电导 1 nS，初始漏电约 24 nA。实际 P1 带载样例首周期末为 0.716351 A、12.007010 V，高侧漏电约 24.707 nA；该样例不套用钳位参考。测试同时比较开关缓存前后轨迹、1 和 1.3 µs 分步、自然根与门极同刻，以及独立的相切、双穿越、拒步和循环反例。

## RC 放电示例

```cpp
#include <ddea/kernel/initial.hpp>
#include <ddea/kernel/stepper.hpp>

using namespace ddea::kernel;
const CircuitPlan plan({{Kind::R, "R1", "out", "0", 1000},
                        {Kind::C, "C1", "out", "0", 1e-6}});
LinearSolver solver;
Stepper stepper(plan, solver);
State state = from_storage(plan, {{"C1", 1.0}});
const Trial trial = stepper.trial(state, 50e-6);
state = trial.second_half.end; // 调用方接受后才替换旧状态
const double voltage = state.x[plan.node("out")];
```

- 全部数值采用 SI 单位。端口顺序为正、负；支路电流从正端流出至负端。节点 `"0"` 为参考地，索引 `-1`，不能直接下标访问。独立源的 `signal(t)` 覆盖常数值，必须是确定、无副作用的函数。
- `CircuitPlan` 先按首见顺序排列非地节点电压，再按元件顺序排列 L、独立电压源和受控电压源的电流。`rows()` 可反查行名与直接写入该行的元件；电流控制量必须引用已有支路未知量。改变接线或参数后重新编译计划，不要替换仍被 `Stepper` 引用的对象。
- `operating_point` 将激励冻结在给定时刻。`from_storage` 必须按 ID 指定每个 C 的端电压与 L 的支路电流；用电容连通分量合并 KCL，与其他代数约束联立。允许一致的冗余约束。若状态不唯一，常量源网络额外检查一次微分约束；需要源导数的时变高指标网络和仍欠定的网络不支持，不添加寄生参数。
- `Snapshot` 仅用于同一进程内同一计划或其副本，保存与恢复都检查一致性。重新编译后须重新初始化。它不是跨进程、控制器或工程级快照。
- 每次运行独享 `LinearSolver`，容量 0 关闭复用；缓存同时核对版本键、实际步长和完整矩阵。`fixed` 只走一个 TR-BDF2 步，用于固定步长对照；`trial` 从同一已知状态比较整步与两半步，返回误差合格的候选。调用方须把下一预约与剩余时长折算为步长上限，不能直接把建议步长当作承诺终点。
- 非法参数与数值失败分别以 `std::invalid_argument`、`std::runtime_error` 报告。失败时保留调用方原状态；求解尝试仍计入 `stats()`。`Stepper` 本身仅覆盖固定拓扑光滑段。

## V01 内存回归记录

Windows x64，CMake 4.3.4、Ninja、Eigen 3.4.0；MSVC 19.44 Release 与 clang-cl 21.1.8 Debug 均通过 6 项测试（含独立算例）。下表为 Release 实测。夹具和判据固定在 [v01_test.cpp](../../tests/kernel/v01_test.cpp)，可用上面的 `ctest -V` 复跑。

RC：1 kΩ、1 µF、初值 1 V；RL：10 Ω、10 mH、初值 0 A、10 V 阶跃。同在 1 ms 比较 `exp(-1)` V 和 `1-exp(-1)` A。误差比要求 3.5–4.5；粗步用于验阶，最细步另验输出误差。

| 步长 | RC 端电压 / V | RL 电流 / A | 两者绝对误差数值 | 前档误差 / 本档误差 |
|---|---:|---:|---:|---:|
| τ/20 | 0.367842073480 | 0.632157926520 | 3.73677e-5 | — |
| τ/40 | 0.367870121483 | 0.632129878517 | 9.31969e-6 | 4.009543 |
| τ/80 | 0.367877113960 | 0.632122886040 | 2.32721e-6 | 4.004660 |

LC：1 mH 与 1 µF 并联，初始 1 V、0 A。由电压和归一化电流逐步累计相角，100 周期后与 V01 参考表逐项比较，差均小于 0.000001 个百分点或 0.000001°。

| 每周期步数 | 幅值损失 | 未折回相位差 |
|---:|---:|---:|
| 20 | 6.806315% | −142.540560° |
| 50 | 0.456508% | −22.960186° |
| 100 | 0.057294% | −5.745591° |
| 200 | 0.007167% | −1.436745° |

RC 固定步测试含外部截步、同键改阻值和仅改激励：关闭缓存分解 10 次，开启后 3 次，各阶段值完全相等。自适应测试在 0.43 ms、1 ms 设硬边界，局部 `rtol=1e-9`、电压 `atol=1e-11 V`，接受 239 步、拒绝 3 步；缓存开关不改变接受轨迹。这些边界由测试指定，不代表已验证自然事件定位。
