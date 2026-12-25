# Q18 独立代理盲测与回归

两轮样例都在各自候选冻结后定义。再次运行这些样例属于回归检查。新一轮独立盲测需要在候选冻结后使用全新电路和独立参考。这里的结果不能替代人工验收。

## 运行

在 Windows 仓库根目录执行。先准备独立的候选目录，其中应有 `candidate.json`、`capabilities.json`、`release/` 和 `ui/`。测试前后均按文件重新计算候选身份。

```powershell
$env:DDEA_BLIND_ROUND = '2'
$env:DDEA_BLIND_FROZEN = 'target/topology-final'
$env:DDEA_BLIND_REPORT = 'target/acceptance/topology-blind-recheck'
$candidate = (Get-Content -Raw -Encoding utf8 (Join-Path $env:DDEA_BLIND_FROZEN 'candidate.json') | ConvertFrom-Json).candidate
python -B tests/topology/blind/accept.py $candidate
python -B tests/topology/blind/score.py $candidate
```

轮次默认 2，默认候选目录为 `target/topology-final`，报告目录为 `target/acceptance/topology-blind-v2`。第 1 轮默认分别为 `target/topology-blind` 和 `target/acceptance/topology-blind`。建议单独指定新报告目录，以保留首轮证据。执行脚本可在指纹后附加需要运行的编号，完整汇总要求同一报告目录中具备该轮全部样例。

## 证据与判定

- `accept.py` 仅复制启动用的现有工程，工作台从新建空白电路开始。冒烟模式只指定宿主另存的文件名。每个合法样例由宿主实际保存，再开新进程执行仿真和 CLI 重放。原始操作、回执、记录与重放结果保存在样例目录，执行结果写入 `execution.json`。
- `score.py` 按同一候选和样例定义复核结果，写入各目录的 `verification.json` 及总表 `report.json`。同一编号多次试验保留各次原件。第二轮旧 B09 单列在 `regression`，不计入新盲样。
- `reference.py` 按独立支路方程和 KCL 求有理数解。参考端序从盲样定义取得，内部节点名只用于映射。按《05_验收规范》V07 的半开区间触发预约事件，保留终点记录并检查末次锁存值。该参考适用于这两组无储能电路。
- 非法样例核对阻断状态、界面诊断码、对象定位、原因、指针、修复提示和未触发保存或作业。整张图缺地时使用全体元件指针，未绑定门极在界面端子阶段校验具体引脚。
