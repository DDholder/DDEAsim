# 平台运行时 P2：独立工作进程与可核验记录

对应 [P1–P2](../../docs/04_实施计划.md#平台运行时子计划) 和 [V00、V04、V05 的平台分项](../../docs/05_验收规范.md)。`validate` 只读；`run` 和 `replay` 在 Windows 上启动与 CLI 同目录的 `ddea_worker.exe`，记录采样、事件及终态。独立平台构建仅支持离散 PI 样本计算和电路端激励记录；根工程另有 [G1 Buck 闭环](../../docs/G1.md)。`simulated: true` 仅用于成功完成的电路仿真；`match: true` 表示输入及依赖复核成功，且两次提交帧（含事件）逐项相同。

## 快速试用

在仓库根目录、已启用 MSVC x64 的开发者终端中运行（CMake 3.24+、Ninja）。中文 MSVC 环境下请在首次配置和后续构建时使用相同的 UTF-8 代码页，避免 Ninja 漏跟踪头文件。若已有构建目录显示 `#deps 0`，请换新目录配置。

```powershell
chcp 65001 > $null
cmake -S libs/platform -B build/platform -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build/platform --parallel 4
ctest --test-dir build/platform --output-on-failure
$cli = '.\build\platform\ddea.exe'
& $cli validate tests/platform/fixtures/pi.ddea
& $cli validate tests/platform/fixtures/buck.ddec
& $cli run tests/platform/fixtures/pi.ddea --out build/first
& $cli replay build/first --out build/repeated
& $cli recover build/repeated
```

也可从仓库根构建目标 `ddea_platform` 和 `ddea`，用 `ctest -R '^platform\.'` 筛选测试。优先使用已安装的 nlohmann_json 3.11+，否则下载校验过的 3.11.3；离线时可在配置时指定 `-DFETCHCONTENT_SOURCE_DIR_NLOHMANN_JSON=<已解压源码根目录>`。Windows 使用系统 BCrypt，其他系统需 OpenSSL Crypto 开发包。

每条命令向标准输出写一条 UTF-8 JSON。退出码 `0` 成功，`1` 用法错误，`2` 工程或依赖无效，`3` 记录无效或重放不匹配，`4` 输出冲突或 I/O 异常，`5` 未获准或无支持的执行器，`6` 作业失败。失败时 `source` 指示输入或输出位置，`diagnostics` 逐条给出 `code`、JSON Pointer `pointer` 和 `message`。`--out` 的父目录必须存在，目标必须是新目录，重放也禁止写入原记录内部。

## 作业与证据

- 采样作业的 `experiment.workload` 显式指定 `kind`、输入 `signal` 与 `samples`（1 至 100000 个）。`pi-samples` 使用现有离散 PI，对 `vout` 电压逐拍计算占空比；样例前三拍为 0.5、0.5101、0.5102。`stimulus` 只记录注入的 `duty` 和左右值，不计算电路响应。采样从 0 开始，用单一时钟的周期，不能超出实验结束时刻。未知模块、工程自报的构建指令和授权不能触发执行。
- 根构建的 `buck-g1` 作业只接受 `kind` 和 `mode`。它由工作进程推进电路；原生模式只允许同次构建锁定的固定固件，与 `platform.native` 隔离测试模块无关。每个提交含 `trace`，提交数不等于原始波形采样点数。
- 宿主通过 [RunSession](include/ddea/platform/session.hpp) 串行启动、单步、暂停、恢复、取消和收尾；`interrupt()` 可从另一线程中断卡死的工作进程。CLI 自动运行至末拍，交互控制由 C++ API 提供。协议版本 1，握手序号 0，后续命令从 1 递增；仅缓存最近一次应答。错误运行 ID、跳号、同号异内容、非法状态均拒绝。
- `waves/N.json` 和 `events.jsonl` 先写入并回读，再发布 `waves/N.index.json`。`S` 是已知最终提交号，失联时为 `null`，另存 `lastSeen`；`D` 是从头连续可核验的提交号，不是文件数。暂停确认前刷尾，恢复复用存活的实例；协作取消可以有完整的已运行前缀，但终态仍是 `cancelled`。`metrics.json`、`diagnostics.jsonl` 后发布 `manifest.json`。记录校验用于识别损坏，不是防伪签名或断电持久性保证。
- `recover` 只读扫描连续前缀，即使没有最终清单也可检查；返回的 `ok` 指扫描成功，不代表作业完成。不会跳过破损块、修改记录或从末帧续算。只有完整的 P2 成功记录可以直接 `replay`，P1 测试记录不能冒充真实轨迹。每次重放重新检查权限，不执行记录中的指令。
- `platform.native` 仅在 MSVC 64 位测试构建启用。以固定 C 源和生成接口在子进程中实际构建、加载 DLL，核验工具链、依赖、授权、PDB、ABI 与独立实例，验证异常隔离。它不提供任意用户 DLL 的授权或系统级沙箱，不承诺人工断点调试已验收。`platform.session` 覆盖控制竞争、崩溃、强停与写入失败，`platform.recorder` 覆盖背压、刷尾及块损坏。

## 单工程契约

见 [Buck 电路](../../tests/platform/fixtures/buck.ddec)、[控制器](../../tests/platform/fixtures/pi.ddea) 和 [公共接口](include/ddea/platform/project.hpp)。两个样例是独立输入，未接成闭环。

- UTF-8 JSON；必填 `schemaVersion`、`interfaceVersion`（`"1.0"`，支持主版本 1）、`projectId`、`kind`、`ports`。`.ddec` 对应 `circuit`，`.ddea` 对应 `control`。`read_project` 保留原文档供检查；未知主版本不能生成有效快照。非空 `instances` 或非 `self` 端点报 `reference.unsupported`，不展开引用。
- `ports` 使用稳定的 `portId`，声明 `name`、`direction`、`kind`、`dtype`、正整数 `width`、SI `unit`（无量纲为 `1`）、`clockId`。输出还需声明 `directInputs`，没有直接依赖时为 `[]`。时钟为内建 `continuous` 或 `clocks` 中具有正周期 `period`（秒）的 `clockId`。
- `connections` 每项的 `from`、`to` 均为 `{"instanceId":"self","portId":"..."}`。信号和触发要求输出到输入、单驱动；物理端子用 `inout`。`components` 校验唯一 `id`、`type` 和可选 `model` 引用；模型必须按原相对路径列入 `resources`。器件参数、实验细节留给后续领域编译器，不做求解可行性承诺。
- `resources` 显式列出 `relativePath`、可选 `sha256` 和 `restricted`（默认 `false`）。路径相对于工程目录，拒绝绝对路径、父目录、设备名和链接等。P1 不搜索传递依赖；用到的文件必须逐项声明。
- `validate` 只读，和 `run` 共用 `prepare_project`。顶层 `view` 不参与摘要；其余字段（含 `experiment`）、按声明顺序排列的资源清单共同计算 SHA-256。JSON 对象键排序、数组顺序保留，资源按原始字节计算。
- `snapshot/input.json` 保存规范化模型、依赖路径、摘要和受限标记，不复制资源字节。`replay` 复核记录与快照，重新校验冻结模型，从清单中记录的原工程目录逐项比对依赖，不重新读取当前工程文件。缺失或变化时拒绝输出新记录。摘要只判断内容一致性，不表示已授权执行；只应重放来源可信的本地记录。
