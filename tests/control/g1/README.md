# G1 前联调：理想同步 Buck 与控制时序

这里验证 [验收规范中的 V05](../../../docs/05_验收规范.md) 的控制侧分项，不是 G1 放行报告。使用 N1 的 `CircuitPlan`、`from_storage` 和 `Stepper`，在门极或负载变化时保留电感电流和电容电压，重算代数量。理想强制同步开关把开关节点接到 24 V 或 0 V，允许反向电流，死区为零。不是二极管续流模型，也没有套用 P1 的静态示例损耗卡。

## 构建和验证

在本工作树根目录运行，需要 C11 和 C++20 编译器，以及根工程的 Eigen 和 nlohmann/json 依赖。`BUILD_TESTING=OFF` 时不启用 C 固件测试。

```powershell
cmake -S . -B build/g1 -DBUILD_TESTING=ON
cmake --build build/g1 --config Release --parallel 4
ctest --test-dir build/g1 -C Release -j 4 --output-on-failure
ctest --test-dir build/g1 -C Release -R 'control.g1.closed' -V
```

通过 CTest 的 `FIXTURES_REQUIRED` 强制依赖：解析参考、固件、指标三组测试可并行；解析参考通过后启动固定门极测试；开环、固件与指标都通过后才进入闭环。只选闭环测试时也会带上前置项。

1. 固定 50% 占空比，比较 100 ns 和 50 ns 两种积分步长下的电流与电压，对照分段矩阵指数解析解。解析对象独立于数值积分器，但闭环对照复用相同的控制时序。
2. 反馈使用内置 PI，随后换成静态编译的 [C 固件](firmware.c)。C 编译器给出 ABI 大小、偏移和对齐量，独立校验后才允许调用。两次运行逐 tick 比对电压、电流、采样值、写回、寄存器和门极。
3. 硬件时序使用 12 位 ADC，量程 0–24 V。每周期起点装载和触发，0.1 µs 锁存、0.3 µs 结果有效、1.1 µs 写回。再在每个接受 tick 前注入一次拒绝的控制提交，检查没有额外固件调用或轨迹差异。这是控制侧拒步注入，不代替求解器自然拒步联测。
4. 从实际高侧门极提取变化表，关闭分解缓存，**不调用控制器**重放同一对象，逐 tick 核对电感电流和输出电压。RMS 在线采用分段线性平方积分，离线反向 Simpson 复算，相对偏差门限 0.01%。极值和末 1 ms 均值与解析对象对照，门限 0.5%。

## 向量交接

在 Windows 多配置构建中，可向闭环程序传入一个**不存在**的输出目录。程序先运行验证，随后写入两份对照表；不覆盖已存在的目录。

```powershell
./build/g1/tests/control/g1/Release/control_g1_closed.exe build/g1/trace-new
```

- `gates.csv`：高侧实际电平首值和每次变化，`tick,id,drive,high,priority`。`tick_seconds=1e-7`，`stop_tick=200000`，`drive=duty`。不能按默认 1 ns 解读，也不能把固定输入回放当作闭环。
- `samples.csv`：区间 `[0,20 ms)` 内每个已接受 tick 的电压、电流、ADC 寄存器、有效标记、占空比写回（空白表示本拍未写）、活动与影子比较值、上下管电平。电压与电流是该 tick 向前积分之前的连续状态，门极作用于下一段。在线计量另含 20 ms 终点，不在终点多触发 ISR。

初始 12 V、1 A，L=100 µH，C=220 µF，5 ms 时负载从 12 Ω 变为 6 Ω。100 kHz 控制任务在 20 ms 内启动 2,000 次，门极表含 4,000 条记录（含初值）。正式 G1 还需 N2 换流与根定位、P2 受控加载及记录背压、A2 对照和 V00–V05 联合回归；本夹具不加载外部 DLL，不写入正式运行记录。
