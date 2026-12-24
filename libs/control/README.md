# 控制算法 C1–C2：离散控制与外设时序

`ddea_control` 是独立的 C++20 静态库，使用调用方给出的仿真时刻，不创建独立时钟。对应[实施计划 C1a–C2f](../../docs/04_实施计划.md#控制算法子计划)和[控制设计 CA01–08](../../docs/07_控制算法详细设计.md)。根工程额外构建 `ddea_control_project`，用 P1 校验工程并映射端口，控制运行库本身不依赖 JSON 或电路求解器。

从仓库根目录可单独构建并查看轨迹：

```sh
cmake -S libs/control -B build/control-c2 -DBUILD_TESTING=ON
cmake --build build/control-c2 --config Release
ctest --test-dir build/control-c2 -C Release --output-on-failure
ctest --test-dir build/control-c2 -C Release -V -R 'control.channel'
```

## C1：控制计划

```cpp
#include <ddea/control/plan.hpp>
using namespace ddea::control;

const ControlPlan plan({"buck/pi/ready", 1e-8, PeriodicClock(1000, 30)},
                       {"ref.v", "adc.v"},
                       {{"pi.duty", "ref.v", "adc.v", {0.01, 10, 0.5, 0.05, 0.95}}});
auto run = plan.start();
auto frame = run.accept({30, 1, 0, "buck/pi/ready", 0}, {{"ref.v", 12}, {"adc.v", 11}});
double command = frame.pi.at("pi.duty").duty; // 0.5101，尚未装载
```

- 每个 `ControlPlan` 描述一个触发源、一个同步任务。端口使用稳定的 `实例.输出` 全名；`order()` 可查瞬时依赖及执行顺序，`analyze_graph()` 可查强连通分量。反馈需显式声明 `UnitDelay`，它在本拍输出旧值，全部计算成功后才采集新值。本阶段拒绝瞬时环，不自动插入延时。
- 每次 `start()` 产生独立积分量、延时槽和触发历史。协调器按 `(tick, 微步, 优先级, 稳定 ID, 序号)` 从小到大处理事件，只在接受时间后调用 `accept()`。输入快照必须完整且无额外端口。失败不消耗触发、不更新状态；帧中的输出由调用方决定发布时刻。
- 周期触发从序号 0 开始，`tick = phase + sequence × period`，首拍 `dt` 为周期。边沿模式传 `std::nullopt` 代替周期时钟，由 `EdgeTrigger` 对已提交的电平筛选方向，首拍 `dt = 0`。后续按实际触发间隔乘以每 tick 秒数。试算和拒步不提交电平或事件。

## 逐拍核对

[联合夹具](../../tests/control/plan_test.cpp)使用 100 kHz、每 tick 10 ns、初始比较值 500。每周期先装载再启动采样，偏移 10 tick 锁存给定输入，30 tick 触发 PI，110 tick 将 `round(duty × 1000)` 写入影子寄存器。下表是固定输入的期望值，不是电路仿真结果。

| 输入 V | PI tick | 积分量 | 占空比命令 | 写入 tick | 装载 tick | 装载后比较值 |
|---:|---:|---:|---:|---:|---:|---:|
| 11 | 30 | 0.0001 | 0.5101 | 110 | 1000 | 510 |
| 13 | 1030 | 0 | 0.49 | 1110 | 2000 | 490 |
| 12 | 2030 | 0 | 0.5 | 2110 | 3000 | 500 |

`control.counter` 另以 100 tick 周期验证装载前、同刻、后一 tick 写入，`control.pi` 覆盖上下限冻结和反向退出。

## C2：采样、回调与门极

以下例子用固定输入复现上表首拍。`ControlChannel` 是固定频率、边沿对齐的单通道参考实现；`ControlPlan` 和内存固件都可以通过回调接入。协调器对已接受的整数 tick 从 0 连续调用，不用主机时间推算 `dt`。

```cpp
#include <ddea/control/channel.hpp>
#include <ddea/control/pi.hpp>
using namespace ddea::control;

DiscretePi pi({0.01, 10, 0.5, 0.05, 0.95});
ChannelConfig config{"buck/pi/ready", 1e-8, {false, 10, 20, 0, 25.5, 8},
                     1000, 500, 2, 80}; // 周期、初始比较、死区、写回偏移，单位 tick
ControlChannel channel(config, [&](double, double dt, double value) {
    return pi.step(12, value, dt).duty;
});
for (Tick tick = 0; tick <= 1000; ++tick) {
    const auto frame = channel.step(tick, {11, 11}, TimeDecision::accepted).value();
    // frame.adc.value、frame.isr.write、frame.pwm.active 分别是读数、写入和生效值。
}
```

- `TimeDecision::rejected` 返回空，不消耗采样、触发或门极事件。回调抛错、输出非有限或写入无法表示的比较值时，通道停止，不在原实例上重试。比较值为 `round(duty × period)`，边沿计数范围 `[0, period)`，不将满占空比静默改为其他值。
- 硬件模式在窗口末端按配置读取左值或右值，转换完成时才更新码值和读数。示例 8 位、0–25.5 V，步距 0.1 V；第 10、30、110、1000 tick 分别锁存、可读并启动中断、写回、装载。理想模式在采样 tick 的微步 1 直接发布，不量化、不追加写回延迟；同 tick 仍先装载旧值。
- 中断忙时默认丢弃，`BusyPolicy::coalesce` 只保留最新的一个挂起请求。`dt` 按实际启动间隔计算，写回与目标装载同刻记超期。`stats()` 可查启动、丢弃、合并及超期数。
- `Pwm` 可单独配置中心对齐、峰值装载、周期替换和故障锁存。变频生效时旧版本待开通失效；故障优先封波，解除后重新等待死区。固定频率通道不自动切换 PFM。

### 工程接口与验证边界

`project_ports()` 只读校验单时钟控制工程，用稳定 `portId` 映射输入输出；各方向保留声明顺序，触发端口不进入数据结构。布尔字段通过明确指定的 `uint8_t` ID 限制为 0/1。`CBlock` 校验布局及调用约定后才初始化；默认同一 `step` 入口只允许一个实例。原生模块的实际描述符必须来自独立的构建证据，不能拿期望布局代替实测布局。

[通道测试](../../tests/control/channel_test.cpp)对照理想和硬件轨迹，逐 tick 注入拒步并核对重放、故障及慢中断。[工程测试](../../tests/control/project_ports_test.cpp)读取 [P1 PI 样例](../../tests/platform/fixtures/pi.ddea)，对照内置 PI 和内存回调。后者通过根工程构建运行：

```sh
cmake -S . -B build/control-c2-root -DBUILD_TESTING=ON
cmake --build build/control-c2-root --config Release
ctest --test-dir build/control-c2-root -C Release -R 'control.project_ports' --output-on-failure
```

这些结果仅覆盖 V03/V04 控制侧分项。真实动态库的受控构建与加载、工作进程崩溃和超时、V05 真实 Buck 负载阶跃与数据完整性仍需跨线验证。
