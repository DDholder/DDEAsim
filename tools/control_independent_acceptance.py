"""独立控制验收。在 CLI、正式工作进程和重放中核对独立推导的逐拍参考。"""

from copy import deepcopy
from math import exp
import os
import re

from control_evidence import ROOT, check, digest, invoke, read, write


FIXTURES = ROOT / "tests/control/unified/independent"
PERIOD = 1e-5
TOL = 1e-12


def link(src, dst, port="in", transfer=None):
    edge = {"from": {"componentId": src, "portId": "out"},
            "to": {"componentId": dst, "portId": port}}
    if transfer:
        edge["transfer"] = transfer
    return edge


def graph(blocks, edges, end=0.0002, record=PERIOD):
    return {"schemaVersion": "1.0", "interfaceVersion": "1.0", "projectId": "independent",
            "kind": "control", "ports": [], "clocks": [{"clockId": "sample", "period": PERIOD}],
            "components": [dict({"clockId": "sample"}, **b) for b in blocks], "controlLinks": edges,
            "experiment": {"workload": {"kind": "control-unified"}, "endTime": end,
                           "samplePeriod": record}}


def pi_doc(initial, direction=1, reverse=1):
    doc = read(FIXTURES / "buck-controller.ddea")
    doc["components"][1]["initialIntegral"] = initial
    expmt = doc["experiment"]
    expmt["inputs"]["measurement"]["initial"] = 12 - direction
    expmt["inputSequence"] = [{"time": reverse * PERIOD, "values": {"measurement": 12 + direction}}]
    expmt["endTime"] = (reverse + 4) * PERIOD
    return doc


def clocks(early=False, flipped=False, phase=0):
    doc = graph([{"id": "one", "type": "Constant", "value": 1, "clockId": "slow"},
                 {"id": "delay", "type": "UnitDelay", "initialValue": 0, "clockId": "slow"},
                 {"id": "fast", "type": "Gain", "gain": 1}],
                [link("one", "delay"), link("delay", "fast", transfer={"kind": "hold"})], end=0.001)
    doc["clocks"][0].update(microstep=int(early), priority=1 if flipped else -1)
    doc["clocks"].append({"clockId": "slow", "period": 0.0002, "phase": phase,
                          "priority": -1 if flipped else 1})
    return doc


def algebraic():
    return graph([{"id": "one", "type": "Constant", "value": 1},
                  {"id": "first", "type": "Sum", "weights": {"in1": 1, "in2": 0.5}},
                  {"id": "second", "type": "Gain", "gain": 0.2}],
                 [link("one", "first", "in1"), link("second", "first", "in2"),
                  link("first", "second")], end=5e-5)


def frames(folder):
    waves = folder / "waves"
    return [frame for i in range(1, len(list(waves.glob("*.index.json"))) + 1)
            for frame in read(waves / f"{i}.json")["frames"]]


def events(rows, source=None):
    return [e for frame in rows for e in frame["events"] if not source or e["source"] == source]


class Suite:
    def __init__(self, work, cli, report):
        self.work, self.cli = work, cli
        self.results = report["results"]
        self.cases = self.results["cases"] = {}
        self.failed = self.results["rejections"] = {}
        self.max_error = 0

    def compare(self, actual, expected, label):
        error = abs(actual - expected)
        self.max_error = max(error, self.max_error)
        check(error <= TOL, f"{label} 首差，实测 {actual}，期望 {expected}")

    def run(self, name, doc):
        out = self.work / name
        out.mkdir()
        source = out / "control.ddea"
        write(source, doc)
        inspection = read(invoke(out, "plan", self.cli, "compile", source, "--target", "control", "--explain"))
        first = read(invoke(out, "run", self.cli, "run", source, "--out", out / "run"))
        # 破坏副本后重放，不能从现有文件偷读参数。
        write(source, {"projectId": "已修改"})
        second = read(invoke(out, "replay", self.cli, "replay", out / "run", "--out", out / "replay"))
        manifest = read(out / "run/manifest.json")
        check(second["match"] and first["simulated"] and manifest["engine"] == "control-unified/1"
              and first["planDigest"] == second["planDigest"] == inspection["planDigest"],
              f"{name} 运行与计划版本不符")
        actual, repeated = frames(out / "run"), frames(out / "replay")
        check(len(actual) == len(repeated) == first["D"] == first["S"], f"{name} 记录前缀不完整")
        for index, (a, b) in enumerate(zip(actual, repeated)):
            check(a == b, f"{name} 重放第 {index+1} 帧不一致")
        trace = events(actual)
        check(digest(out / "run/events.jsonl") == digest(out / "replay/events.jsonl"), f"{name} 事件流首差")
        end = doc["experiment"]["endTime"]
        check(all(e["tick"] < round(end * 1e12) for e in trace), f"{name} 终点多执行一拍")
        self.compare(actual[-1]["time"], end, name + " 终点")
        self.cases[name] = {"digest": first["digest"], "planDigest": first["planDigest"],
                            "frames": len(actual), "events": len(trace), "firstReplayDifference": None,
                            "eventsSha256": digest(out / "run/events.jsonl")}
        return actual

    def reject(self, name, doc, code):
        out = self.work / name
        out.mkdir()
        write(out / "control.ddea", doc)
        response = read(invoke(out, "reject", self.cli, "run", out / "control.ddea",
                               "--out", out / "run", expected=2))
        d = response["diagnostics"][0]
        check(d["code"] == code and not (out / "run").exists(), f"{name} 拒绝原因或时机错误 {d}")
        if code.startswith("control.loop_"):
            check("first" in d["message"] and "second" in d["message"], f"{name} 缺少闭环路径")
        self.failed[name] = d

    def controllers(self):
        for name, ini, direction, reverse in [
                ("A", 0.45, 1, 1), ("lower", -0.45, -1, 1), ("long", 0.45, 1, 200),
                ("zero", 0.0, 1, 1)]:
            rows = self.run(name, pi_doc(ini, direction, reverse))
            trace = events(rows, "controller.out")
            check(len(trace) == reverse + 4, f"{name} 周期数量不一致")
            for i, event in enumerate(trace):
                positive = i < reverse
                delta = direction * 0.0001
                if ini == 0:
                    expected = delta * (i + 1 if positive else 2 * reverse - i - 1)
                else:
                    expected = ini if positive else ini - delta * (i - reverse + 1)
                error = direction if positive else -direction
                command = min(0.95, max(0.05, 0.5 + 0.01 * error + expected))
                check(event["tick"] == i * 10_000_000 and event["sequence"] == i
                      and event["inputs"]["in"] == error and event["state"]["frozen"] == (ini != 0 and positive),
                      f"{name} 第 {i} 拍触发或冻结位错误")
                self.compare(event["state"]["integral"], expected, f"{name} 第 {i} 拍积分")
                self.compare(event["right"], command, f"{name} 第 {i} 拍输出")
            self.cases[name]["first"] = trace[0]["right"]
            self.cases[name]["reverse"] = trace[reverse]["right"]

        pid = pi_doc(0)
        pid["components"][1].update(type="PID", kd=1e-5, filterRadS=1000)
        trace = events(self.run("pid", pid), "controller.out")
        self.compare(trace[0]["right"], 0.5201, "PID 首拍")
        self.compare(trace[1]["state"]["derivative"], 0.01 * (exp(-0.01) - 2), "PID 滤波")
        self.compare(trace[1]["right"], 0.49 + 0.01 * (exp(-0.01) - 2), "PID 反向")
        restored = graph([{"id": "ref", "type": "Constant", "value": 1},
                          {"id": "reset", "type": "Step", "stepTime": PERIOD, "initialValue": 0, "finalValue": 1},
                          {"id": "a", "type": "PI", "kp": 0, "ki": 10},
                          {"id": "b", "type": "PI", "kp": 0, "ki": 10}],
                         [link("ref", "a"), link("ref", "b"), link("reset", "a", "reset")], end=4e-5)
        rows = self.run("reset", restored)
        a, b = events(rows, "a.out"), events(rows, "b.out")
        for i, (left, right) in enumerate(zip(a, b)):
            check(left["state"]["reset"] == (i > 0) and not right["state"]["reset"], "复位事件归属错误")
            self.compare(left["state"]["integral"], 0 if i else 0.0001, "复位目标")
            self.compare(right["state"]["integral"], (i+1)*0.0001, "非复位目标")

    def interval(self):
        doc = graph([{"id": "value", "type": "Constant", "value": 1},
                     {"id": "delay", "type": "UnitDelay", "initial": 0},
                     {"id": "integral", "type": "PI", "kp": 0, "ki": 1000, "bias": 0,
                      "min": -10, "max": 10, "initialIntegral": 0}],
                    [link("value", "delay"), link("delay", "integral")])
        a = self.run("B-10", doc)
        doc["experiment"]["samplePeriod"] = 0.00005
        b = self.run("B-50", doc)
        check(self.cases["B-10"]["planDigest"] == self.cases["B-50"]["planDigest"]
              and events(a) == events(b) and len(events(a)) == 60, "B 记录间隔改变了计划或控制事件")
        check([r["values"] for r in a[::5]] == [r["values"] for r in b], "B 公共样点不一致")
        for name, row in [("B-10", a[10]), ("B-50", b[2])]:
            self.cases[name]["at100us"] = row["values"]["integral.out"]
            self.compare(self.cases[name]["at100us"], 0.10, name)

    def rates(self):
        for name, p, expected in [("C", clocks(), (0, 1)), ("C-priority", clocks(flipped=True), (0, 1)),
                                  ("C-early", clocks(early=True), (1, 1)),
                                  ("C-phase", clocks(phase=0.000015), (0, 0))]:
            rows = self.run(name, p)
            fast, slow = events(rows, "fast.out"), events(rows, "delay.out")
            check(len(fast) == 100 and len(slow) == 5 and (fast[20]["right"], fast[21]["right"]) == expected,
                  f"{name} 任务次数或同微步可见性错误")
            if name == "C-phase":
                check(fast[22]["right"] == 1 and slow[1]["tick"] == 215_000_000, "C 相位错误")
            if name == "C-early":
                check(fast[20]["microstep"] == 1 and slow[1]["microstep"] == 0, "C 微步丢失")
            self.cases[name]["at200us"] = fast[20]["right"]
            self.cases[name]["at210us"] = fast[21]["right"]
        average = graph([{"id": "source", "type": "Ramp", "startTime": 0, "initialValue": 1, "slope": 100000},
                         {"id": "mean", "type": "Hold", "clockId": "slow"},
                         {"id": "raw", "type": "ZOH", "clockId": "slow"}],
                        [link("source", name, transfer={"kind": "decimate", "phase": 2, "filter": kind})
                         for name, kind in (("mean", "boxcar"), ("raw", "none"))], end=7e-5)
        average["clocks"].append({"clockId": "slow", "microstep": 1, "phase": 2e-5, "period": 4e-5})
        rows = self.run("decimate", average)
        for source, reference in (("mean.out", (2, 5.5)), ("raw.out", (3, 7))):
            selected = events(rows, source)
            check(len(selected) == 2, "抽取触发数错误")
            for i, value in enumerate(reference):
                self.compare(selected[i]["right"], value, source + " 抽取相位")

    def loops(self):
        rows = self.run("linear", algebraic())
        for frame in rows:
            self.compare(frame["values"]["first.out"], 10/9, "线性环第一路")
            self.compare(frame["values"]["second.out"], 2/9, "线性环第二路")
        doc = algebraic()
        doc["components"][2]["gain"] = 2
        self.reject("singular", doc, "control.loop_singular")
        implicit_delay = deepcopy(doc)
        implicit_delay["controlLinks"][1]["transfer"] = {"kind": "hold"}
        self.reject("same-task-transfer", implicit_delay, "control.transfer")
        doc["components"][2] = {"id": "second", "type": "Saturation", "clockId": "sample"}
        self.reject("nonlinear", doc, "control.loop_nonlinear")
        delayed = deepcopy(doc)
        delayed["components"][2] = {"id": "second", "type": "UnitDelay", "clockId": "sample", "initialValue": 0.5}
        rows = self.run("explicit-delay", delayed)
        self.compare(rows[0]["values"]["first.out"], 1.25, "显式延时首拍")
        self.compare(rows[1]["values"]["first.out"], 1.625, "显式延时第二拍")
        doc["components"][2]["type"] = "ISR"
        doc["components"].append({"id": "interrupt", "type": "ClockSource", "clockId": "sample"})
        doc["controlLinks"].append({"from": {"componentId": "interrupt", "portId": "trig"},
                                    "to": {"componentId": "second", "portId": "trig"}})
        self.reject("isr", doc, "control.loop_isr")

    def signals(self):
        doc = read(FIXTURES / "local-signals.ddea")
        rows = self.run("local", doc)
        check([r["values"]["limit.out"] for r in rows] == [0.125, 0.5, 0.5, -0.5, -0.5, -0.5],
              "信号链权重、限幅或延时首差")
        doc["components"].reverse()
        doc["controlLinks"].reverse()
        check(rows == self.run("local-reordered", doc), "重排后正式逐拍记录变化")
        doc = pi_doc(0)
        doc["experiment"]["inputSequence"][0]["time"] = doc["experiment"]["endTime"]
        self.reject("invalid-time", doc, "control.input")
        doc = graph([{"id": "k", "type": "Constant", "value": 1}], [], end=0.000023)
        tail = self.run("partial", doc)
        check(len(tail) == 4 and len(events(tail)) == 3, "非整拍终点未正确截断")


def run(work, target, report):
    opts = ("--release", "--locked", "--offline", "--target-dir", target)
    invoke(work, "build", "cargo", "build", *opts, "-p", "ddea-cli", "--bin", "ddea",
           "--bin", "ddea_worker", timeout=900)
    cli = target / "release/ddea.exe"
    bins = [cli, cli.with_name("ddea_worker.exe")]
    report["binaries"] = {p.name: digest(p) for p in bins}
    suite = Suite(work, cli, report)
    for method in (suite.controllers, suite.interval, suite.rates, suite.signals, suite.loops):
        print("复核", method.__name__, flush=True)
        method()
    report["results"]["maxAbsError"] = suite.max_error
    rust = report["results"]["tests"] = {}
    for name, package, args, keys in [
        ("control", "control", ("--test", "unified_machine"), ["uc06", "uc07", "uc08", "uc09", "uc10"]),
        ("record", "record", ("--test", "control"), ["uc08", "uc09"]),
        ("cli", "cli", ("--test", "control_execution"), ["uc06", "uc07", "uc09"]),
        ("app", "app", ("--test", "independent_control"), ["uc09"]),
        ("desktop", "desktop", ("--bin", "desktop_host", "unified_control_"), ["unified_control_"])
    ]:
        result = invoke(work, name, "cargo", "test", *opts, "-p", "ddea-" + package, *args,
                        env={**os.environ, "DDEA_U2_RECORD": str(work / "A/run")}, timeout=900)
        passed = re.findall(r"^test (\S+) \.\.\. ok$", result.read_text(encoding="utf-8"), re.M)
        check(all(any(key in item for item in passed) for key in keys), f"{name} 缺少实际通过的用例")
        rust[name] = passed
    ui = ROOT / "ui/packages/workbench"
    invoke(work, "typecheck", "node", "node_modules/typescript/bin/tsc", "--noEmit", cwd=ui)
    invoke(work, "workbench", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/controlInspection.test.tsx", "tests/controlRun.test.tsx", cwd=ui)
    import control_baseline_vectors
    legacy = work / "legacy"
    legacy.mkdir()
    report["results"]["legacy"] = control_baseline_vectors.run(ROOT, cli, legacy)
    check(report["binaries"] == {p.name: digest(p) for p in bins}, "验收期间二进制文件发生变化")
    report["checks"] = {f"UC{n:02d}": "通过" for n in range(6, 11)}
