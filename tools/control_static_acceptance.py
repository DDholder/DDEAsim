"""U1 静态控制计划验收。逐项复核原始诊断和工作进程拒绝原因。"""

import copy
import os
import re

from control_evidence import ROOT, check, digest, invoke, read, write


FIXTURES = ROOT / "tests/control/unified/plan"
V06 = ROOT / "tests/app/fixtures/a3/v06_buck_coupled"


def variants(out):
    original = read(FIXTURES / "standalone.ddea")
    negative = {
        "missing-port": "connection.port", "cross-rate": "connection.clock",
        "unknown": "control.unsupported", "cycle": "reference.cycle",
        "direction": "connection.direction", "unit": "connection.unit",
        "width": "connection.width", "writers": "connection.drivers",
    }
    for case in negative:
        doc = copy.deepcopy(original)
        if case == "cycle":
            doc["instances"] = [{"instanceId": "recursive", "relativePath": "cycle.ddea",
                                 "targetProjectId": doc["projectId"], "interfaceVersion": "1.0",
                                 "fidelity": "L1", "overrides": {}}]
        elif case == "direction":
            doc["controlLinks"][0]["to"]["portId"] = "out"
        elif case in ("unit", "width"):
            doc["components"][0][case] = "V" if case == "unit" else 2
        elif case == "writers":
            doc["controlLinks"].append(doc["controlLinks"][0])
        else:
            continue
        write(out / (case + ".ddea"), doc)
    return negative


def commands(work, target, cases):
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-cli", "--bin", "ddea",
           "--bin", "ddea_worker", timeout=900)
    tests = {}
    for name, package, args, required in [
        ("project", "project", ("--test", "control_plan"), ["uc03_", "uc04_", "uc05_"]),
        ("compiler", "compiler", ("--lib", "--test", "topology", "uc05"),
         ["uc05_preview_never_initializes", "uc05_static_checks", "uc05_preview_checks"]),
        ("worker", "cli", ("--test", "control_plan"), ["uc03_", "uc04_", "uc05_"]),
        ("desktop", "desktop", ("--bin", "desktop_host", "uc04_uc05_read_only"),
         ["uc04_uc05_read_only_inspection_and_diagnostics"])
    ]:
        result = invoke(work, name, "cargo", "test", *opts, "-p", "ddea-" + package, *args,
                        env={**os.environ, "DDEA_U1_DESKTOP_CASES": str(cases)}, timeout=900)
        passed = re.findall(r"^test (\S+) \.\.\. ok$", result.read_text(encoding="utf-8"), re.M)
        check(all(any(key in item for item in passed) for key in required), f"{name} 缺少实际通过的用例")
        tests[name] = passed
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/controlInspection.test.tsx", cwd=ui)
    return tests


def run(work, target, report):
    cases = work / "cases"
    cases.mkdir()
    negative = variants(cases)
    original = {p: digest(p) for folder in [cases, FIXTURES, V06]
                for p in folder.iterdir() if p.suffix in (".ddea", ".ddec", ".json")
                and "circuit-l1" not in p.name}
    write(work / "inputs.json", {p.relative_to(ROOT).as_posix(): v for p, v in original.items()})
    tests = commands(work, target, cases)
    cli = target / "release/ddea.exe"
    bins = [cli, cli.with_name("ddea_worker.exe")]
    report["binaries"] = {p.name: digest(p) for p in bins}
    desktop = read(cases / "desktop.json")
    report["results"]["tests"] = tests

    def compile_doc(path, name, valid=True):
        res = read(invoke(work, name, cli, "compile", path, "--target", "control",
                          "--explain", expected=0 if valid else 2))
        check(res["ok"] == valid and res["stage"] == "structural", f"{name} 预检状态不符")
        check(res["migration"]["readOnly"], f"{name} 迁移不是只读")
        return res

    compiled = {}
    for case, file in {
        "standalone": FIXTURES / "standalone.ddea", "control-root": FIXTURES / "control-root.ddea",
        "circuit-root": FIXTURES / "circuit-root.ddec",
        "v06-circuit": V06 / "buck_circuit_entry.ddec", "v06-control": V06 / "buck_control_entry.ddea",
        "native": FIXTURES / "native.ddea",
    }.items():
        res = compile_doc(file, case)
        plan = res["plan"]
        check(res["planDigest"] == plan["digest"] and plan["version"] == "ddea.control-plan/1"
              and plan["tasks"] and plan["blocks"] and plan["sources"], f"{case} 缺少任务或来源")
        check(file.name in desktop, f"{case} 缺少桌面预检")
        for key in ("plan", "requiresTrust", "migration", "digest", "ok"):
            check(desktop[file.name][key] == res[key], f"{case} 桌面与命令行 {key} 不一致")
        compiled[case] = plan["digest"]
    check(compiled["v06-circuit"] == compiled["v06-control"], "实验双入口结果有差异")
    for i in range(3):
        state = compile_doc(FIXTURES / "native.ddea", f"native-{i}")
        check(state["requiresTrust"] and state["plan"]["digest"] == compiled["native"],
              "原生控制块未要求授权或计划不稳定")
    report["results"]["plans"] = compiled
    issues = {}
    for case, expected in negative.items():
        file = case + ".ddea"
        path = cases / file if (cases / file).exists() else FIXTURES / file
        response = compile_doc(path, "explain-" + case, False)
        errors = response["diagnostics"]
        check(errors == desktop[file]["diagnostics"], f"{case} 桌面和命令行诊断不一致")
        first = errors[0]
        check(first["code"] == expected and first["source"] and first["pointer"]
              and first["suggestion"] and isinstance(first["path"], list), f"{case} 诊断不完整")
        if expected.startswith("connection."):
            check(first["portId"] and first["componentId"], f"{case} 缺少端口定位")
        if case == "cycle":
            check(first["path"] == ["recursive"], "递归路径有误")
        output = cases / ("blocked-" + case)
        denied = read(invoke(work, "run-" + case, cli, "run", path, "--out", output, expected=2))
        check(denied["diagnostics"] == errors and not output.exists(), f"{case} 运行未在启动前拒绝")
        issues[case] = first
    report["results"]["diagnostics"] = issues

    # 同一个候选上的旧轨迹对照。新图执行在 U2 单独验收。
    from control_baseline_vectors import run as vectors
    legacy = work / "legacy"
    legacy.mkdir()
    report["results"]["legacy"] = vectors(ROOT, cli, legacy)
    for key in ("A", "B", "C"):
        old = ROOT / f"tests/control/unified/legacy/{key}.ddec"
        result = compile_doc(old, f"migration-{key}")
        check(result["plan"]["mode"] == "legacy", f"{key} 旧版语义标志缺失")
        if key == "B":
            check(any("delayed" in s for s in result["migration"]["changes"]), "B 缺少隐式周期提示")
    check(all(digest(p) == v for p, v in original.items()), "预检改变了输入")
    check(report["binaries"] == {p.name: digest(p) for p in bins}, "验收期间二进制文件发生变化")
    report["checks"] = {k: "通过" for k in ("UC03", "UC04", "UC05")}
