# G1 同机对照基准（历史复现）

本基准比较 G1 的 C++ 与 Rust **产品实现**，不是语言跑分。两版源码、探针与脚本一起冻结在 `2470dae`。主线不再包含这套双版本工具。如只需比较主线与旧版的仿真结果，使用[跨版验证](../README.md#验证)。

使用 Windows x64、CPython 3.10+、VS 2022 x64 Developer PowerShell、CMake、Ninja 和稳定版 Rust。先确认 Cargo 能离线构建；[原版构建](G1.md)的 CMake 缓存中 `FETCHCONTENT_SOURCE_DIR_EIGEN`、`FETCHCONTENT_SOURCE_DIR_NLOHMANN_JSON`、`FETCHCONTENT_SOURCE_DIR_WEBVIEW2` 三项须指向本机解压目录。缓存只用来定位依赖，不复制目标文件。

在主线执行 `git worktree add --detach ../DDEAsim-g1-perf 2470dae`，或复用该提交的已有工作树。在该历史工作树根目录依次执行下列命令，示例路径需换成实际输出；不要在同一次测试期间并行编译、跑验收或运行其他高负载任务。

```powershell
python -B tools/perf/build.py ../DDEAsim-g1/build/verify/CMakeCache.txt --jobs 6
$build = 'target/perf-替换为输出编号'
python -B tools/perf/run.py $build --pairs 6
$raw = "$build/run-替换为输出编号/raw.json"
python -B tools/perf/summary.py $raw --pairs 6
python -B tools/perf/memory.py $raw
python -B tools/perf/summary.py $raw --pairs 6 --csv "$build/results.csv"
```

## 计量口径

- `build.py` 在独立副本中按 C++、Rust、Rust、C++ 顺序构建，C++ 拷贝版本控制中的原生文件，Rust 拷贝工作区源码及锁文件。产品范围为 CLI、worker、固件、分析工具、桌面宿主；不含测试、前端、下载和复制。各两次全新输出目录，磁盘缓存不清空。`clean` 含 CMake 配置，`compile` 不含；Rust 两项均为 Cargo 整条命令。每轮先无改动检查，再在 Buck 耗尽报错字符串末尾加一个字符并重建，然后无改动检查、还原并重建。`edit` 仅代表该修改，Cargo 使用 Release 默认的非增量编译策略，仍复用未变动的依赖。构建耗时及各命令日志保存在构建目录。
- `run.py` 只在构建副本中加入探针，不修改产品。各场景先预热一对，再按指定偶数次数串行交替顺序。`kernel` 是已建网的固定门极开环 `advance` 循环，含 5 ms 负载阶跃；`feedback` 是内置硬件时序模式 `BuckRun::step` 的完整 2001 帧，包含采样、控制与内存帧生成。两项使用进程内单调时钟，不含初始化、IPC 和落盘。终点电压、电流必须与对应正式运行相等。两项工况不同，不能直接相减当作控制器开销。
- 五种 `run` 场景计时从创建 CLI 进程至其退出，包括工作进程、IPC、异步记录及发布校验。每次要求 `S=D=2001`，退出后按顺序读取 32 个数据块、32 个索引、事件及指标，比较拼接内容的 SHA-256。`metrics` 使用同一份 C++ 预热记录，计时包括启动、读回、校验、转换和复算；不含界面渲染。
- `windows_job.py` 将挂起的新进程加入单独的 Windows Job 再恢复，采集整个进程树的 `PeakJobMemoryUsed`，包括控制台辅助进程；不是 RSS、物理内存、单独的堆大小或各进程峰值之和。所有内存值均为进程全生命周期峰值，包括探针初始化。`cpu` 为整棵进程树的用户态加内核态 CPU 秒数，不作为主耗时指标。
- `memory.py` 对同一份 `hardware` 记录比较 `recover`（逐块校验并丢弃）和 `read_verified`（保留全部帧），每项一对预热和六对正式测量。仅分析读回路径，不能视为对整次仿真的堆分配归因。
- 每个输出目录保留原始 JSON、命令日志及所有记录。`pair=0` 一律不计入汇总。`summary.py` 校验轮数、配对完整性、各工况输出指纹后，报告中位数、最小值和最大值。加速比为两版中位耗时之比（C++ / Rust），不是百分比；另保留逐对加速比分布。运行前预留数 GB 磁盘空间。
