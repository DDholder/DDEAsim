"""Q02 存量工程、目录与 Q01 双入口的只读基线检查。只在临时目录中写入工程副本。"""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
WORKBENCH = ROOT / "ui/packages/workbench"
# 基线 6fe6fd1 的 25 份夹具，使用两套读取器核对后冻结不含布局的模型摘要。
# 完整快照摘要还依赖模型卡原始字节，每次在同一工作树内比较，避免混入换行转换。
BASELINE = {
    "tests/app/fixtures/a3/breaking_port/parent.ddec": "connection.port",
    "tests/app/fixtures/a3/breaking_port/sub.ddea": "6e843d27c0a9df847baecfccd77bc2acb816e322edca4cae95c43d01c23279aa",
    "tests/app/fixtures/a3/cblock_sample/cblock_project.ddea": "50cf713f2e2b58528046e91faae292da64bab0304fb210394749220fb80d58bd",
    "tests/app/fixtures/a3/cycle/node_a.ddec": "reference.cycle",
    "tests/app/fixtures/a3/cycle/node_b.ddea": "reference.cycle",
    "tests/app/fixtures/a3/pi_samples_composite/pi_inner.ddea": "92db486e72fa90a31a5befef096755fd726a7175e16d9095e91632d5fe7e5cf5",
    "tests/app/fixtures/a3/pi_samples_composite/pi_samples_root.ddea": "d934d1cfd662d27bf16a97fa64870e3b7811bf983e906060aa04c29e58f38fe2",
    "tests/app/fixtures/a3/sibling_reuse/dual_channel_root.ddec": "f23a662b59da84c5dd0a799d879183ddedf93fc95e0afd7fa46153aeb52e3d75",
    "tests/app/fixtures/a3/sibling_reuse/pi_template.ddea": "bc5d393abe15ebd6a361f55f5a451859c30096111e120795852c733aa4010764",
    "tests/app/fixtures/a3/v06_buck_coupled/buck_circuit_entry.ddec": "5263d41343606d1ea72388d2407f123c42d132a0c19cd9b78fd693bee8ecdd43",
    "tests/app/fixtures/a3/v06_buck_coupled/buck_control_entry.ddea": "5263d41343606d1ea72388d2407f123c42d132a0c19cd9b78fd693bee8ecdd43",
    "tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec": "5263d41343606d1ea72388d2407f123c42d132a0c19cd9b78fd693bee8ecdd43",
    "tests/app/fixtures/a3/v06_buck_coupled/buck_pi.ddea": "1209bbbc0a62f77be8a77cd43432009a216220245b0bc2933db53ec9356c37d8",
    "tests/app/fixtures/a4/v09_model_diff/buck_l2_folded_conflict.ddec": "46e0245a8e6ee5d567f5b9f7822193e158828c8a970b5bf4adb88e1da565a173",
    "tests/app/fixtures/a4/v09_model_diff/buck_l2_missing_driver.ddec": "96d362cd536ba8443d1c2ff6f5a1a5615776fd85359ee7ca8f678e52e18d110e",
    "tests/app/fixtures/a4/v09_model_diff/buck_l2_pin_mismatch.ddec": "d67d0a2ccd2cd1ab2ca8c732ed1eadf3ad6c8ecfe338be8699038e2c95eb9378",
    "tests/app/fixtures/a4/v09_model_diff/buck_l2_unreadable.ddec": "78a6e745c97639189e9167aa11a60b6d6c7ff5165ea4578e30ea8cdc7b972911",
    "tests/app/fixtures/a4/v09_model_diff/buck_l2_valid.ddec": "c25afbb30649fa885e230bd4e7a53f8894ee0669eccf1420a87e49a839294526",
    "tests/g1/acceptance/buck.ddec": "15ec7535618622a2c84b90a907585c40e9e0e2393184899b2e28b29ad7f95b13",
    "tests/kernel/fixtures/v02.ddec": "81b77ff91ea83b92a80c24a448898e4db26dffb7ebd7546eb4616d05a79976c4",
    "tests/platform/fixtures/buck.ddec": "4e1d9aed8b9a66a4586eb45c349a50b4ab45ddc15354ad562b6b9e3eaa47efcb",
    "tests/platform/fixtures/pi.ddea": "035998e8fadc58a5989de5bdeb4401336e4dc0732293541b6332858f84fd2bbb",
    "tests/platform/p3/block.ddea": "4c2d483d1b37553db7f1f744a2619684a7fb74cbe2475252826c07c25c58b1b5",
    "tests/platform/p3/entry.ddea": "e9bef5204a313831961700edb09d982cde0e88957ae4b6444d5e04d0ee7b62bc",
    "tests/platform/p3/root.ddec": "e9bef5204a313831961700edb09d982cde0e88957ae4b6444d5e04d0ee7b62bc",
}

# 执行目标指能表达此能力的有界配置，不代表任意放置都能直接仿真。
LIMITS = {
    "Scope": ("observer", "仅读取已记录通道，不生成信号。"),
    "MeasurementProbe": ("observer", "两端接入可观测网络后，按冻结的极性和时钟取差分。"),
    "PWM": ("circuit-l1", "在实验 drives 中明确驱动标识及占空比或控制输入。"),
    "R": ("circuit-l1", "阻值须为有限正值。"),
    "L": ("circuit-l1", "电感须为正，初始电流须与网络约束相容。"),
    "C": ("circuit-l1", "电容须为正，并联初始电压须相容。"),
    "Ground": ("circuit-l1", "公共参考网标记，不额外引入功率支路。"),
    "Voltage": ("circuit-l1", "独立电压源的极性和理想源约束必须相容。"),
    "Current": ("circuit-l1", "独立电流源须满足节点电流约束。"),
    "Mutual": ("circuit-l1", "互感引用两条不同的电感支路，不单独设置电气端子。"),
    "StateSpace": ("circuit-l1", "连续单状态器件需给出输入电压端子，采样状态块需显式配置时钟。"),
    "VariableResistor": ("circuit-l1", "需绑定受支持的电阻信号源，运行中阻值保持为正。"),
    "ControlledSource": (None, "需明确受控源类别与控制端口，不能推断器件方程。"),
    "Diode": ("circuit-l1", "按受支持的二极管模型及方向检查换流条件。"),
    "MOSFET": ("circuit-l1", "按 Mosfet 方程绑定门极和模型，源标识原样保留。"),
    "Saturation": ("localSignal", "通用 L1 需显式表达为 Limit 及上下界。"),
    "Hold": ("circuit-l1", "需在 controls 中明确配置 ZOH 及采样周期。"),
    "Comparator": (None, "通用 L1 尚无独立比较器的控制块映射。"),
    "TransferFn": (None, "不能自动转换任意阶传递函数，需使用受支持的状态方程。"),
    "BuckAveragePlant": (None, "平均模型只适用于独立分析，不能充当瞬态功率网络。"),
    "CBlock": (None, "通用 L1 禁止编译或加载外部代码，原生作业另行授权。"),
    "ADC": (None, "仅已有控制实验定义采样侧，不能独立接入任意网络。"),
    "ISR": (None, "中断时序依赖专用控制配置。"),
    "ClockSource": (None, "触发时钟需要受支持的任务绑定。"),
}
for group, target, reason in [
    ("VCCS VCVS", "circuit-l1", "需显式给出控制电压正负端和增益。"),
    ("CCCS CCVS", "circuit-l1", "需明确控制支路、取流方向及增益。"),
    ("IGBT Switch", "circuit-l1", "需明确门极驱动，模型卡须受信任。"),
    ("Constant Step Ramp SineWave PulseGenerator TriangleWave Sawtooth Clock",
     "localSignal", "本地数值信号可用，接入功率网络需要显式激励或电阻绑定。"),
    ("Gain Sum PI PID UnitDelay", "circuit-l1",
     "仅支持实验 controls 的显式输入和时钟，状态空间限单状态，不能隐式转换任意控制图。"),
]:
    for name in group.split():
        LIMITS[name] = (target, reason)

# 直接加载工作台源码，调用两库实际的筛选和放置工厂，不解析 TS 文本或依赖旧 dist。
CATALOG = """
import {createServer} from 'vite';
const server = await createServer({
  server:{middlewareMode:true,hmr:false,watch:null},
  optimizeDeps:{noDiscovery:true},appType:'custom',logLevel:'error'
});
try {
  const c = await server.ssrLoadModule('/src/componentCatalog.ts');
  const items = [];
  for (const kind of ['circuit', 'control']) {
    const doc = {kind, experiment:{workload:{kind:kind === 'circuit' ? 'circuit-l1' : 'pi-samples'}}};
    for (const group of c.filterCatalog(kind)) for (const part of group.items) {
      const {type,label,descriptor,capabilities} = part;
      const created = c.createCatalogComponent({...doc, components:[
        {id:'A',type:'L'}, {id:'R',type:'R'}, {id:'B',type:'L'}
      ]},type,'part');
      const portIds = descriptor.ports.map(p=>p.portId);
      const hasInterface = type === 'Mutual'
        ? portIds.length === 0 && created.p === 'A' && created.n === 'B'
        : portIds.length > 0;
      items.push({type,label,kind,group:group.title,capabilities,ports:descriptor.ports,
        valid:created.type===type && created.id==='part' && hasInterface &&
          new Set(portIds).size===portIds.length && !c.canPlaceComponent(kind,type,true)});
    }
  }
  console.log(JSON.stringify(items));
} finally { await server.close(); }
"""


def run(cmd, cwd=ROOT, env=None):
    result = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, timeout=600)
    if result.returncode:
        tail = (result.stdout + result.stderr).decode("utf-8", "replace")[-1800:]
        raise RuntimeError(f"{cmd[0]} 执行失败，退出码 {result.returncode}。{tail}")
    return result.stdout.decode("utf-8")


def catalog():
    entries = json.loads(run(["node", "--input-type=module", "-e", CATALOG], cwd=WORKBENCH))
    types = {}
    for item in entries:
        name, kind = item["type"], item.pop("kind")
        target, limit = LIMITS.get(name, (None, None))
        row = types.setdefault(name, {"target": target, "limit": limit, "libraries": {}})
        if kind in row["libraries"]:
            raise ValueError(f"目录重复项 {kind}/{name}")
        row["libraries"][kind] = item
    for row in types.values():
        row["ok"] = bool(row["limit"]) and all(v["valid"] for v in row["libraries"].values())
    return types


def project_inventory(folder, release):
    paths = sorted(filter(None, run(["git", "ls-files", "-z", "--", "*.ddec", "*.ddea"]).split("\0")))
    request, output = folder / "request.json", folder / "projects.json"
    request.write_text(json.dumps(paths, ensure_ascii=False), encoding="utf-8")
    cmd = ["cargo", "test", "--locked", "-p", "ddea-cli", "--test", "topology_inventory"]
    if release:
        cmd.append("--release")
    run(cmd + ["--", "--exact", "inventory_legacy_projects"],
        env={**os.environ, "DDEA_INVENTORY_INPUT": str(request), "DDEA_INVENTORY_OUTPUT": str(output)})
    projects = json.loads(output.read_bytes())
    if set(projects) != set(paths):
        raise ValueError("盘点输出与受版本管理的工程清单不符。")
    for path, row in projects.items():
        cli, tree = row["readers"]["cli"], row["readers"]["tree"]
        if "rejected" in cli:
            key = cli["rejected"][0]["code"]
            category = "预期拒绝" if key == BASELINE.get(path) else "未分类拒绝"
        else:
            key = cli["model"]
            if not cli["workload"]:
                category = "编辑或模板"
            elif not cli["builtin"]["allowed"]:
                category = "需专用路径或另行授权"
            else:
                category = "内置实验候选"
        row["category"] = category
        row["baseline"] = BASELINE.get(path)
        row["ok"] = (cli == tree and key == BASELINE.get(path, cli.get("model"))
                     and row["modelPreserved"] and row["fileUnchanged"] and row["layoutStable"]
                     and len(row["saves"]) == 2 and row["saves"][0] == row["saves"][1]
                     and row["saves"][0]["stable"])
    return projects


def variants(folder, release):
    target = ROOT / Path(os.environ.get("CARGO_TARGET_DIR", "target"))
    exe = target / ("release" if release else "debug") / ("ddea.exe" if os.name == "nt" else "ddea")
    source = ROOT / "tests/app/fixtures/a3/v06_buck_coupled"
    for name in ["buck_circuit_entry.ddec", "buck_control_entry.ddea", "buck_pi.ddea", "buck-model.json"]:
        shutil.copyfile(source / name, folder / name)
    file = "buck_coupled.ddec"
    results = {}
    for case in ["A", "B", "B-reordered", "C", "D"]:
        doc = json.loads((source / file).read_bytes())
        cap = dict(id="C_11", type="C", p="out" if case == "A" else "node_1",
                   n="0", value=1e-5, initialVoltage={"A": 12, "D": 2}.get(case, 0))
        if case == "C":
            del cap["p"]
        additions = [cap]
        if case.startswith("B"):
            additions.append(dict(id="Rf", type="R", p="out", n="node_1", value=10))
        doc["components"].extend(reversed(additions) if case == "B-reordered" else additions)
        original = json.dumps(doc).encode()
        (folder / file).write_bytes(original)
        plans = []
        for entry in ["buck_circuit_entry.ddec", "buck_control_entry.ddea"]:
            for action in ("validate", "compile"):
                args = [exe, action, entry]
                if action == "compile":
                    args += ["--target", "L1", "--explain"]
                proc = subprocess.run(args, cwd=folder, capture_output=True, timeout=30)
                reply = json.loads(proc.stdout)
                expected = case == "A" if action == "validate" else case != "C"
                diag = reply.get("diagnostics", [{}])[0] if not reply.get("ok") else {}
                ok = reply["ok"] == expected and proc.returncode == (0 if expected else 2)
                if action == "compile":
                    if expected:
                        nets = reply.get("nets", {})
                        ok &= reply.get("migrationPreview") is True and bool(reply.get("planDigest"))
                        if case.startswith("B"):
                            ok &= (set(nets.get("node_1", [])) == {"Rf.n", "C_11.p"}
                                   and set(nets.get("out", [])) == {"L1.n", "C1.p", "load.p", "Rf.p"})
                        elif case == "A":
                            ok &= "C_11.p" in nets.get("out", [])
                        elif case == "D":
                            ok &= nets.get("node_1") == ["C_11.p"]
                    else:
                        ok &= diag.get("code") == "circuit.open_terminal" and diag.get("pointer") == "/components/6/p"
                elif not expected:
                    ok &= diag.get("code") == "trust.denied"
                plans.append(dict(entry=entry, action=action, ok=ok, status=proc.returncode,
                                  planDigest=reply.get("planDigest"), digest=reply.get("digest"),
                                  diagnostic=diag, nets=reply.get("nets")))
        results[case] = {
            "ok": (all(p["ok"] for p in plans) and plans[1]["planDigest"] == plans[3]["planDigest"]
                   and (folder / file).read_bytes() == original),
            "checks": plans,
        }
    return results


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser(description="核对通用 L1 的旧工程、目录和双入口只读报告。")
    ap.add_argument("--out", type=Path, default=ROOT / "target/acceptance/topology/inventory.json", help="报告文件")
    ap.add_argument("--release", action="store_true", help="使用发布版命令行")
    args = ap.parse_args()
    report = dict(format="ddea.topology-inventory/1", ok=False, profile="release" if args.release else "debug",
                  limits=["临时文件为工程层规范 JSON 往返，不覆盖桌面保存操作。",
                          "目录核对类型、端口、放置与目标限制，不等同于逐个数值验收。",
                          "双入口只检查旧目标预检及通用编译报告，不启动仿真或工作进程。"])
    try:
        with tempfile.TemporaryDirectory(prefix="ddea-inventory-") as tmp:
            folder = Path(tmp)
            projects = report["projects"] = project_inventory(folder, args.release)
            report["unknownRejectedAndPreserved"] = True
            entries = report["catalog"] = catalog()
            checks = report["variants"] = variants(folder, args.release)
        report["missingProjects"] = sorted(BASELINE.keys() - projects.keys())
        report["missingTypes"] = sorted(LIMITS.keys() - entries.keys())
        report["counts"] = {"projects": len(projects), "types": len(entries),
                            "projectClasses": dict(Counter(v["category"] for v in projects.values())),
                            "libraries": dict(Counter(k for v in entries.values() for k in v["libraries"]))}
        report["failed"] = [name for section in (projects, entries, checks)
                            for name, row in section.items() if not row["ok"]]
        report["ok"] = not any(report[name] for name in ("missingProjects", "missingTypes", "failed"))
    except (OSError, RuntimeError, ValueError, KeyError, subprocess.SubprocessError) as error:
        report["error"] = str(error)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({k: v for k, v in report.items() if k not in ("projects", "catalog", "variants", "limits")},
                     ensure_ascii=False))
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
