# DDEAsim 线性数值内核（N1）

`ddea_kernel` 是无界面的 C++20 静态库，接收已展开的内存电路。它不读取工程文件，不管理事件或提交时钟。范围见[数值内核设计](../../docs/06_数值内核详细设计.md)及 [V01 验收规范](../../docs/05_验收规范.md)。

## 独立构建

在仓库根目录、VS 2022 x64 开发者命令行中执行（CMake ≥ 3.24、Ninja）：

```sh
cmake -S libs/kernel -B build/kernel -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build/kernel
ctest --test-dir build/kernel --output-on-failure
ctest --test-dir build/kernel -R kernel.v01 -V
```

优先使用已安装的 Eigen 3.4；没有时自动下载并核验 3.4.0 源码包，只使用头文件。离线配置可传 `-DFETCHCONTENT_SOURCE_DIR_EIGEN=<已解压的绝对路径>`（该目录包含 `Eigen/Core`），或传 `-DEigen3_DIR=<配置文件所在目录>`。也可从仓库根工程链接 `ddea_kernel`。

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
- 非法参数与数值失败分别以 `std::invalid_argument`、`std::runtime_error` 报告。失败时保留调用方原状态；求解尝试仍计入 `stats()`。当前仅覆盖固定拓扑光滑段，不在步内定位开关过零。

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
