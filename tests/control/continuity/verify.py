"""用同一只读控制模板和冻结包复验 UC18 的跨入口链路。只向新证据目录写入。"""
import argparse
from copy import deepcopy
import math
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "tools"))
from control_evidence import ROOT, check, digest, invoke, read, write
from control_independent_acceptance import events, frames


ACCEPTANCE = ROOT / "target/acceptance"
PACKAGE = ACCEPTANCE / "control-U9-candidate-267031631/packages"
ZIP_HASH = "84f2a06f6deb2f53463fce0d123bc7e4dbbb44f62c0b75a5c530ea53a4e0eb1b"
FIXTURES = ROOT / "tests/control/unified"
JOINT = FIXTURES / "joint"
VECTOR = FIXTURES / "independent/buck-controller.ddea"
DESIGN = ROOT / "tests/control/c3/buck.json"
PERIOD = 1e-5


def controller(doc):
    return next(c for c in doc["components"] if c["id"] == "controller")


def effective(template, overrides):
    doc = deepcopy(template)
    # 与冻结回放一致，独立根通过参数表承载实例覆盖，控制块原文不动。
    params = {p["parameterId"]: p for p in doc["parameters"]}
    for key, value in overrides.items():
        params[key]["default"] = value
    return doc


def run(cli, work, name, entry, target):
    plan = read(invoke(work, name + "-plan", cli, "compile", entry, "--target", target, "--explain"))
    result = read(invoke(work, name, cli, "run", entry, "--out", work / name))
    rows = frames(work / name)
    manifest = read(work / name / "manifest.json")
    check(result["simulated"] and result["executor"] == "worker" and manifest["recordComplete"]
          and result["D"] == result["S"] == len(rows)
          and manifest["worker"]["planDigest"] == rows[0]["planDigest"] == plan["planDigest"]
          == result["planDigest"], f"{name} 的执行器、计划版本或帧数不符")
    return plan, rows


def vector_a(cli, work, template, project):
    # 独立实验在模板副本上只附加输入，原样保存后也用作 L1 的边界反例。
    source = work / "a.ddea"
    write(source, dict(template, experiment=read(VECTOR)["experiment"]))
    plan, rows = run(cli, work, "a", source, "control")
    frozen = read(work / "a/snapshot/input.json")["model"]
    del frozen["experiment"]
    check(frozen == template, "A 的独立根偏离原模板")
    replay = read(invoke(work, "a-replay", cli, "replay", work / "a", "--out", work / "a-replay"))
    check(replay["match"] and rows == frames(work / "a-replay"), "A 的原生重放有差异")
    ticks = events(rows, "controller.out")
    check([e["state"]["error"] for e in ticks] == [1, -1, -1, -1, -1], "A 的输入或采样次数错误")
    if controller(template)["type"] == "PI":
        check(ticks[0]["right"] == 0.95 and ticks[0]["state"]["frozen"]
              and abs(ticks[1]["right"] - 0.9399) < 1e-12
              and abs(ticks[1]["state"]["integral"] - 0.4499) < 1e-12, "A 的反向释放不符")
    invalid = deepcopy(project)
    invalid["instances"][0]["relativePath"] = source.name
    write(work / "with-experiment.ddec", invalid)
    # 后续候选可能直接允许含实验的子工程，单独记录该能力，不把预期拒绝计作链路失败。
    args = [str(cli), "compile", str(work / "with-experiment.ddec"), "--target", "L1", "--explain"]
    with (work / "with-experiment.out").open("xb") as out, (work / "with-experiment.err").open("xb") as err:
        status = subprocess.run(args, cwd=ROOT, stdout=out, stderr=err, timeout=60, check=False).returncode
    write(work / "with-experiment.command.json", dict(command=args, cwd=str(ROOT), exit=status))
    compiled = read(work / "with-experiment.out")
    reason = None if status == 0 else compiled["diagnostics"][0]
    check((status == 0 and compiled["ok"]) or (status == 5 and reason["code"] == "control.binding"
          and reason["pointer"] == "/experiment/coupling"), "带独立实验的模板出现未预期诊断")
    return dict(planDigest=plan["planDigest"], commands=[t["right"] for t in ticks],
                directFileDiagnostic=reason)


def tune(cli, work, template, project):
    block = controller(template)
    pid = block["type"] == "PID"
    parts = {c["id"]: c["value"] for c in project["components"] if "value" in c}
    design = read(DESIGN)
    design.update(vin_v=parts["Vin"], l_h=parts["L1"], c_f=parts["C1"], load_ohm=parts["load"],
                  switching_hz=project["experiment"]["coupling"]["drivers"][0]["frequency"],
                  duty=project["instances"][0]["overrides"]["bias"], kp=0.02, ki=block["ki"],
                  limits=[block["min"], block["max"]], method="zoh")
    del design["prewarp_rad_s"]
    if pid:
        check(block["realization"] == "c3" and block["method"]["kind"] == design["method"],
              "滤波 PID 的离散化不相容")
        design["derivative"] = dict(kd=2e-6, filter_rad_s=block["filterRadS"])
    else:
        del design["derivative"]
    write(work / "design.json", design)
    data = read(invoke(work, "l0", cli, "tune", work / "design.json"))
    point = data["operating_point"]
    check(data["ok"] and data["design"] == design and data["ts_s"] == PERIOD
          and point["voltage_v"] == 12 and point["current_a"] == 1 and point["valley_current_a"] > 0,
          "L0 的设计值、工作点或时钟不符")
    if pid:
        check(data["l1_pi"] is None, "PID 被错误映射为 PI")
        derivative = design["derivative"]
        params = dict(kp=design["kp"], ki=design["ki"], bias=design["duty"],
                      kd=derivative["kd"], filterRadS=derivative["filter_rad_s"])
    else:
        params = data["l1_pi"]
        check(abs(params["kp"] - 0.0199) < 1e-13 and params["ki"] == 10 and params["bias"] == 0.5,
              "PI 的 ZOH 映射不符")
    overrides = dict(params, initialIntegral=0)
    write(work / "preview.json", dict(before=project["instances"][0]["overrides"], after=overrides,
                                     template=project["instances"][0]["relativePath"],
                                     designSha256=digest(work / "design.json")))
    return overrides, data


def l0_inputs(cli, work, model, data):
    # 将原生 L0 的实测输入返回独立控制器。这里不计算控制律或生成对象响应。
    trace = data["trace"]
    ref = data["operating_point"]["voltage_v"] + data["design"]["reference_step_v"]
    experiment = dict(workload={"kind": "control-unified"}, samplePeriod=PERIOD,
                      endTime=len(trace) * PERIOD,
                      inputs={"reference": {"initial": ref}, "measurement": {"initial": trace[0]["voltage_v"]}},
                      inputSequence=[dict(time=i*PERIOD, values={"measurement": v["voltage_v"]})
                                     for i, v in enumerate(trace[1:], 1)])
    write(work / "l0-inputs.ddea", dict(model, experiment=experiment))
    plan, rows = run(cli, work, "l0-inputs", work / "l0-inputs.ddea", "control")
    ticks = events(rows, "controller.out")
    check(len(ticks) == len(trace) == 100, "L0 输入回送拍数不符")
    worst = 0
    for i, (sample, tick) in enumerate(zip(trace, ticks, strict=True)):
        err = abs(sample["duty"] - tick["right"])
        check(sample["tick"] == 100*i and tick["tick"] == 10_000_000*i
              and tick["state"]["error"] == ref - sample["voltage_v"]
              and sample["integrator_frozen"] == tick["state"]["frozen"] and err <= 1e-12,
              f"L0 输入回送第 {i+1} 拍首差，L0 为 {sample}，独立控制为 {tick}")
        worst = max(err, worst)
    return dict(planDigest=plan["planDigest"], ticks=len(ticks), maxCommandError=worst)


def hardware(rows, samples):
    latches, ready, writes, loads, gates = (events(rows, name) for name in
                                          ("adc.latch", "adc.ready", "isr.write", "pwm.load", "gate.duty"))
    check(len(gates) == 2*len(samples), "实际门极边沿数量不符")
    previous = 50
    for i, (s, latch, adc, writeback, load) in enumerate(zip(samples, latches, ready, writes, loads, strict=True)):
        tick = 100*i
        code = math.floor(max(0, min(24, latch["left"])) * 4095 / 24 + 0.5)
        compare = math.floor(100*s["outputs"]["duty"] + 0.5)
        rise, fall = gates[2*i:2*i+2]
        check(latch["hardwareTick"] == tick + 1 and adc["sample"] == latch["left"]
              and adc["hardwareTick"] == s["hardwareTick"] == tick + 3 and adc["code"] == code
              and s["inputs"]["measurement"] == adc["right"] and abs(adc["right"] - code*24/4095) < 1e-12
              and writeback["hardwareTick"] == tick + 11 and writeback["right"] == s["outputs"]["duty"]
              and writeback["shadow"] == compare and load["hardwareTick"] == tick and load["right"] == previous
              and rise["right"] == 1 and fall["right"] == 0 and abs(rise["eventTime"] - tick*1e-7) < 1e-12
              and abs(fall["eventTime"] - (tick + previous)*1e-7) < 1e-12, f"M3 第 {i+1} 拍时序首差")
        previous = compare
    return dict(firstCode=ready[0]["code"], gateEdges=len(gates), writes=len(writes))


def peer_entry(cli, work, doc, rows):
    alias = read(JOINT / "m2-control.ddea")
    alias["experimentRoot"]["targetProjectId"] = doc["projectId"]
    entry = work / "m2-control.ddea"
    write(entry, alias)
    peer = read(invoke(work, "peer", cli, "run", entry, "--out", work / "peer"))
    primary = read(work / "m2.out")
    check(peer["simulated"] and peer["executor"] == "worker" and peer["digest"] == primary["digest"]
          and peer["planDigest"] == primary["planDigest"], "控制入口与电路入口快照或计划不符")
    for i, (a, b) in enumerate(zip(rows, frames(work / "peer"), strict=True)):
        if a != b:
            raise ValueError(f"两入口第 {i+1} 帧首差，电路为 {a}，控制为 {b}")
    return peer["planDigest"]


def circuit(cli, work, name, doc, model):
    entry = work / (name + ".ddec")
    write(entry, doc)
    plan, rows = run(cli, work, name, entry, "L1")
    instance = doc["instances"][0]
    path = [instance["instanceId"]]
    block = next(b for b in plan["controlPlan"]["blocks"] if b["path"] == path and b["id"] == "controller")
    check(all(block["parameters"][k] == v for k, v in instance["overrides"].items()), f"{name} 覆盖未生效")
    samples = events(rows, "control.sample")
    ticks = events(rows, "controller.out")
    check(len(rows) == 2001 and len(samples) == len(ticks) == 2000, f"{name} 帧数或控制拍数不符")
    changes = events(rows, "load")
    check(len(changes) == 1 and changes[0]["eventTime"] == 0.005
          and changes[0]["left"] == 12 and changes[0]["right"] == 6, f"{name} 负载阶跃错误")
    node = "node_1" if name == "feedback" else "out"
    for i, (s, tick) in enumerate(zip(samples, ticks, strict=True)):
        if name != "m3":
            check(rows[i]["values"][f'V["{node}","0"]'] == s["inputs"]["measurement"]
                  and s["tick"] == 10_000_000*i, f"{name} 第 {i+1} 拍反馈与实际端子不符")
        check(s["path"] == path and s["tick"] == tick["tick"] and s["outputs"]["duty"] == tick["right"]
              and s["outputs"]["enable"] == 1 and tick["state"]["enabled"]
              and tick["state"]["error"] == s["inputs"]["reference"] - s["inputs"]["measurement"],
              f"{name} 第 {i+1} 拍输入或发布首差，采样为 {s}，控制块为 {tick}")
    if block["type"] == "PID":
        check(any(t["state"]["filter"] and t["state"]["derivative"] for t in ticks),
              f"{name} 缺少微分或滤波状态")
    replay = name + "-standalone"
    result = read(invoke(work, replay, cli, "replay", work / name, "--instance", path[0], "--out", work / replay))
    frozen = read(work / replay / "snapshot/input.json")["model"]
    del frozen["experiment"]
    check(frozen == model, f"{name} 的独立回放改变了模板或有效覆盖")
    expected = [{k: v for k, v in e.items() if k != "path"} for e in events(rows)
                if "clockId" in e and e["path"] == path]
    actual = events(frames(work / replay))
    check(result["match"] and result["simulated"] and result["executor"] == "worker"
          and result["sourcePlanDigest"] == plan["planDigest"] and result["samples"] == 2000
          and len(expected) == len(actual) == result["comparedEvents"] == 6000, f"{name} 独立复算不完整")
    for i, (a, b) in enumerate(zip(expected, actual, strict=True)):
        if a != b:
            raise ValueError(f"{name} 回放第 {i+1} 个块事件首差，原始为 {a}，重放为 {b}")
    info = dict(planDigest=plan["planDigest"], replayPlanDigest=result["planDigest"], samples=len(samples),
                firstInput=samples[0]["inputs"], firstCommand=ticks[0]["right"], blockEvents=len(actual))
    if name == "m2":
        info["peerPlanDigest"] = peer_entry(cli, work, doc, rows)
    elif name == "m3":
        info.update(hardware(rows, samples))
    return info


def exercise(cli, work, kind, evidence):
    work.mkdir()
    project = read(JOINT / ("m2.ddec" if kind == "PI" else "m2-pid.ddec"))
    instance = project["instances"][0]
    source = JOINT / instance["relativePath"]
    template = read(source)
    check(controller(template)["type"] == kind and template["projectId"] == instance["targetProjectId"]
          and template["clocks"][0]["period"] == PERIOD, "模板类型、版本或周期不符")
    for file in (source, JOINT / "buck-model.json"):
        shutil.copyfile(file, work / file.name)
    evidence.update(templateSha256=digest(source), instance=instance["instanceId"])
    evidence["a"] = vector_a(cli, work, template, project)
    overrides, data = tune(cli, work, template, project)
    instance["overrides"] = overrides
    model = effective(template, overrides)
    evidence.update(overrides=overrides, l0=l0_inputs(cli, work, model, data))
    for mode in ("m2", "feedback", "m3"):
        print(f"{kind} 正在运行 {mode} 及逐拍回放", flush=True)
        doc = deepcopy(project)
        coupling = doc["experiment"]["coupling"]
        if mode == "feedback":
            fixture = read(JOINT / "buck.ddec")
            doc["components"].extend(c for c in fixture["components"] if c["id"] in ("Rf", "C_11"))
            doc["experiment"]["observations"] = fixture["experiment"]["observations"]
            coupling["measurements"][1]["p"] = "node_1"
        elif mode == "m3":
            coupling["drivers"] = read(JOINT / "m3.ddec")["experiment"]["coupling"]["drivers"]
        evidence[mode] = circuit(cli, work, mode, doc, model)
        check(digest(work / source.name) == evidence["templateSha256"], f"{mode} 改变了控制模板")
    check(evidence["m2"]["firstInput"]["measurement"] == 12 and evidence["m2"]["firstCommand"] == 0.5
          and evidence["feedback"]["firstInput"]["measurement"] == 0
          and abs(evidence["feedback"]["firstCommand"] - (0.74 if kind == "PI" else 0.95)) < 1e-12,
          "改接后首拍反馈或整定命令错误")
    returned = read(invoke(work, "l0-return", cli, "tune", work / "design.json"))
    for i, (a, b) in enumerate(zip(data["trace"], returned["trace"], strict=True)):
        if a != b:
            raise ValueError(f"返回 L0 第 {i+1} 拍首差，原始为 {a}，返回为 {b}")
    check(returned == data, "返回 L0 后工作点、频响或控制参数改变")
    evidence["l0"].update(returnMatched=True, resultSha256=digest(work / "l0.out"))


def check_package(app, expected):
    freeze = read(app.parent / "freeze.json")
    check(digest(app.with_suffix(".zip")) == expected == freeze["sha256"], "ZIP 与预期指纹或清单不符")
    actual = {p.relative_to(app).as_posix(): digest(p) for p in app.rglob("*") if p.is_file()}
    check(actual == freeze["files"], "解压目录与冻结清单不符")
    return len(actual)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--package", type=Path, default=PACKAGE, help="解压目录或含 freeze.json 的上级目录")
    parser.add_argument("--sha256", default=ZIP_HASH, help="预期的 ZIP 指纹")
    args = parser.parse_args()
    app = args.package.resolve()
    if (app / "freeze.json").is_file():
        app = app / "DDEAsim-win-x64"
    cli = app / "runtime/ddea.exe"
    ACCEPTANCE.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix="uc18-continuity-", dir=ACCEPTANCE))
    print(f"证据目录 {work}", flush=True)
    inputs = [Path(__file__), ROOT / "tools/control_evidence.py", ROOT / "tools/control_independent_acceptance.py",
              VECTOR, DESIGN, app.parent / "freeze.json", cli, cli.with_name("ddea_worker.exe")]
    inputs.extend(JOINT / f for f in ("controller.ddea", "controller-pid.ddea", "buck-model.json", "m2-control.ddea",
                                      "m2.ddec", "m2-pid.ddec", "buck.ddec", "m3.ddec"))
    report = dict(ok=False, firstDifference=None, package=str(app), sha256=args.sha256.lower())
    try:
        report["filesBefore"] = check_package(app, report["sha256"])
        paths = {(p.relative_to(ROOT) if p.is_relative_to(ROOT) else p).as_posix(): p for p in inputs}
        report["inputs"] = {key: digest(p) for key, p in paths.items()}
        for kind in ("PI", "PID"):
            report[kind] = {}
            exercise(cli, work / kind, kind, report[kind])
        for key, p in paths.items():
            check(digest(p) == report["inputs"][key], f"输入已改变 {p}")
        report["filesAfter"] = check_package(app, report["sha256"])
        report["ok"] = True
        print("同源模板跨入口复验通过。带独立实验文件的编译结果单列在各自的 directFileDiagnostic 中。")
    except Exception as exc:
        report["firstDifference"] = str(exc)
        print(f"复验中止，首差为 {exc}", file=sys.stderr)
        return 1
    finally:
        write(work / "report.json", report)
    return 0


if __name__ == "__main__":
    sys.exit(main())
