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

涉及桌面应用、前端或宿主修改的任务，交付前必须在当前工作树通过以下检查：

1. `pnpm -r --if-present typecheck`
2. `pnpm -r --if-present build`
3. `pnpm -r --if-present test`
4. `cargo fmt --all --check`
5. `cargo clippy --workspace --all-targets --release --locked -- -D warnings`
6. `cargo build --release --workspace --locked`
7. `cargo test --release --locked --workspace`
8. WebView2 端到端测试：`webview2.py`、`webview2_a3.py`、`webview2_g2.py`、`webview2_a4.py`
9. `python -B tools/verify_g2.py`（须 `ok=true`）
