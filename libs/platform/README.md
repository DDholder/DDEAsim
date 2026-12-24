# 平台运行时 P1：单工程与命令行

对应 [P1a–P1e](../../docs/04_实施计划.md#平台运行时子计划) 和 [V00 静态分项](../../docs/05_验收规范.md)。现在可以检查单工程、锁定输入、核对重放。**`run`、`replay` 使用测试执行器，不推进仿真时钟，不编译或加载用户模块，不产生仿真波形。** `match: true` 表示冻结输入和依赖摘要一致，不是数值回归结论。

## 快速试用

在仓库根目录、已启用 MSVC x64 的开发者终端中运行（CMake 3.24+、Ninja）：

```powershell
cmake -S libs/platform -B build/platform -G Ninja -DCMAKE_BUILD_TYPE=Release
cmake --build build/platform
ctest --test-dir build/platform --output-on-failure
$cli = '.\build\platform\ddea.exe'
& $cli validate tests/platform/fixtures/pi.ddea
& $cli validate tests/platform/fixtures/buck.ddec
& $cli run tests/platform/fixtures/buck.ddec --out build/first
& $cli replay build/first --out build/repeated
```

也可从仓库根构建目标 `ddea_platform` 和 `ddea`，用 `ctest -R '^platform\.'` 筛选测试。优先使用已安装的 nlohmann_json 3.11+，否则下载校验过的 3.11.3；离线时可在配置时指定 `-DFETCHCONTENT_SOURCE_DIR_NLOHMANN_JSON=<已解压源码根目录>`。Windows 使用系统 BCrypt，其他系统需 OpenSSL Crypto 开发包。

每条命令向标准输出写一条 UTF-8 JSON。退出码 `0` 成功，`1` 用法错误，`2` 工程或依赖无效，`3` 记录无效或重放不匹配，`4` 输出冲突或 I/O 异常。失败时 `source` 指示输入或输出位置，`diagnostics` 逐条给出 `code`、JSON Pointer `pointer` 和 `message`；空指针表示文件整体。`--out` 的父目录必须存在，目标必须是新目录，重放也禁止写入原记录内部。

## 单工程契约

见 [Buck 电路](../../tests/platform/fixtures/buck.ddec)、[控制器](../../tests/platform/fixtures/pi.ddea) 和 [公共接口](include/ddea/platform/project.hpp)。两个样例是独立的静态输入，未接成闭环。

- UTF-8 JSON；必填 `schemaVersion`、`interfaceVersion`（`"1.0"`，支持主版本 1）、`projectId`、`kind`、`ports`。`.ddec` 对应 `circuit`，`.ddea` 对应 `control`。`read_project` 保留原文档供检查；未知主版本不能生成有效快照。非空 `instances` 或非 `self` 端点报 `reference.unsupported`，不展开引用。
- `ports` 使用稳定的 `portId`，声明 `name`、`direction`、`kind`、`dtype`、正整数 `width`、SI `unit`（无量纲为 `1`）、`clockId`。输出还需声明 `directInputs`，没有直接依赖时为 `[]`。时钟为内建 `continuous` 或 `clocks` 中具有正周期 `period`（秒）的 `clockId`。
- `connections` 每项的 `from`、`to` 均为 `{"instanceId":"self","portId":"..."}`。信号和触发要求输出到输入、单驱动；物理端子用 `inout`。`components` 校验唯一 `id`、`type` 和可选 `model` 引用；模型必须按原相对路径列入 `resources`。器件参数、实验细节留给后续领域编译器，不做求解可行性承诺。
- `resources` 显式列出 `relativePath`、可选 `sha256` 和 `restricted`（默认 `false`）。路径相对于工程目录，拒绝绝对路径、父目录、设备名和链接等。P1 不搜索传递依赖；用到的文件必须逐项声明。
- `validate` 只读，和 `run` 共用 `prepare_project`。顶层 `view` 不参与摘要；其余字段（含 `experiment`）、按声明顺序排列的资源清单共同计算 SHA-256。JSON 对象键排序、数组顺序保留，资源按原始字节计算。
- `run` 生成 `snapshot/input.json` 和 `manifest.json`。P1 仅记录依赖路径、摘要和受限标记，不复制资源字节。`replay` 复核记录与快照，重新校验冻结模型，从清单中记录的原工程目录逐项比对依赖，不重新读取当前工程文件。缺失或变化时拒绝输出新记录。摘要只判断内容一致性，不表示已授权执行；只应重放来源可信的本地记录。
