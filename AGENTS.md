# DDEAsim Agent 协作与工程约束

本文件定义在本仓库内工作的 AI Agent 与开发者的强制规范。

## 1. 全链路简体中文强制约束

所有面向用户、维护者与操作者的文本**必须使用简体中文**，覆盖以下全部场景：

1. **UI 界面文案**：
   - 窗口标题、菜单、工具栏、停靠区页签、按钮、表单标签、输入占位符、悬停提示（`title`）、无障碍标签（`aria-label`）、状态徽章、空态提示、弹窗、画布/示波器/波特图/扫频图中的文字与图例。
   - 原生系统对话框（打开/保存文件与目录对话框标题、文件类型筛选名称）与原生错误弹窗。
2. **提示与诊断信息**：
   - 状态栏消息、横幅提示、错误说明、校验诊断的 `message` 与 `suggestion`、只读/信任门禁原因、关联编辑器不可用原因。
   - 撤销/重做操作历史标签与新增探针等面向用户的默认显示名称。
3. **日志、命令行与导出报告**：
   - 所有运行时日志输出（如 `eprintln!` / 诊断日志）、命令行参数校验与错误提示。
   - 对比报告（Markdown / HTML）的人类可读标题、章节名、表头、提示与导出完成消息。
4. **文档与提交记录**：
   - 新增文档、交接说明及 Git 提交信息均使用简体中文（提交类型前缀如 `feat(ui):`、`fix(desktop):` 可保持常规格式）。

## 2. 严禁破坏的机器契约与专业符号边界

汉化或新增功能时，**严禁修改**以下机器契约与标准符号：

1. **协议与机器字段**：
   - IPC 消息 `type`（如 `project.loaded`、`job.status`、`model.previewDiff`、`l2.result`、`sweep.overlayResult`、`batch.updated`、`report.exportComparison`、`cblock.compile`、`cblock.debugRun`）。
   - JSON Schema 字段名、canonical model digest 参与计算的键名与默认数值。
   - 诊断 `code`（如 `trust.denied`、`fidelity.unavailable`、`model.unreadable`、`model.pin_mismatch`、`model.missing_driver`、`model.folded_network_conflict`、`reference.port_breaking`、`circuit.*`、`control.*`）。
   - 状态与领域枚举值（如 `accepted` / `running` / `paused` / `completed` / `failed` / `cancelled` / `not_executed`、`L0_analytical` / `L1_injection` / `prototype_measured`、`keep` / `open` / `short`、`debug` / `release`）。
   - HTML `data-testid` 与 `data-*` 属性名及其用于机器判断的值。
   - 开环重放永久标签 `开环重放（不向 L1 反馈）` 不得移除或弱化。
   - 文件通配符（如 `*.json;*.ddea;*.ddec`）、命令行参数名（如 `--peer-unavailable`、`--mode`）及报告中用于溯源的数据原始 ID。
2. **标准工程缩写、单位、品牌与数学符号**：
   - 品牌与组件名：`DDEAsim`、`DDEACircuit`、`DDEAControl`、`WebView2`、`SPICE`、`C-Block`、`SHM`、`JSON`、`CSV`、`HTML`、`Markdown`。
   - 物理单位与量符号：`V`、`A`、`Ω`、`Hz`、`rad/s`、`dB`、`°`、`s`、`ms`、`µs`、`ns`、`J`、`B`、`KiB`、`MiB`、`GiB`。
   - 电力电子与控制缩写：`PI`、`PID`、`THD`、`RMS`、`PWM`、`ADC`、`ISR`、`ZOH`、`Tustin`、`CCM`、`DCM`、`L0`、`L1`、`L2`、`DPT`、`D`、`S`、`C1`、`C2`、`t⁻`、`t⁺`、`Vds`、`Vgs`、`Rg`、`dv/dt`、`di/dt`、`Eon`、`Eoff`、`P95`、`pid`。
3. **UI 测试定位规范**：
   - 自动化测试（Vitest、WebView2 E2E 等）**优先通过 `data-testid` / `data-*` 属性定位元素**，避免依赖易变的纯文本 DOM 选择器。
   - 修改面向用户的中文文案时，应同步更新断言并补充回归检查，防止旧英文文案回流。

## 3. 验证与交付门禁

遵循**最小必要验证原则**：日常开发与局部修复**严禁**动辄触发全量构建、全仓测试或全套 E2E；只运行与当前改动直接相关的检查和用例。

### 3.1 按改动范围精准验证

1. **仅修改前端（`ui/`）且未修改 Rust 代码时**：
   - 仅运行受影响包（及直接依赖方）的 `typecheck`、相关 Vitest 用例与必要的 `build`；
   - **不要**运行 `cargo` 检查或全套 WebView2 E2E。
2. **仅修改 Rust（`crates/`）且未修改前端时**：
   - 优先仅运行受影响 crate 的 `cargo fmt --all --check`、`cargo clippy -p <crate> --all-targets -- -D warnings` 与 `cargo test -p <crate>`；
   - **不要**运行无关 crate 测试或前端测试。
3. **涉及宿主 / IPC / 核心端到端交互且确有必要时**：
   - 按需运行对应的**单个** WebView2 脚本或单个用例（例如 `python -B crates/desktop/tests/webview2_g2.py WebView2G2.<用例名>`），禁止盲目全跑。

### 3.2 全量验收门禁（仅特定场景执行）

以下 9 项全套检查**仅在里程碑集成验收、跨层大规模改动或用户明确要求时**才执行：

1. `pnpm -r --if-present typecheck`
2. `pnpm -r --if-present build`
3. `pnpm -r --if-present test`
4. `cargo fmt --all --check`
5. `cargo clippy --workspace --all-targets --release --locked -- -D warnings`
6. `cargo build --release --workspace --locked`
7. `cargo test --release --locked --workspace`
8. WebView2 端到端测试：`webview2.py`、`webview2_a3.py`、`webview2_g2.py`、`webview2_a4.py`
9. `python -B tools/verify_g2.py`（须 `ok=true`）
