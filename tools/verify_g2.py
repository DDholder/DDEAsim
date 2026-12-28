"""Windows x64 G2 software gate. Run after building the Web workbench.

All modified inputs are private copies. No installed editor, saved trust grant,
external firmware, or hardware data is assumed. A failed gate keeps its evidence.
"""

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from verify_rust import ROOT, TESTS, UI, check, frames


BIN = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "release"
CLI = BIN / "ddea.exe"
DIFF = BIN / "ddea_diff.exe"
HOST = BIN / "desktop_host.exe"
BUCK = TESTS / "app/fixtures/a3/v06_buck_coupled"
WIRED = TESTS / "app/fixtures/wired"
VOUT, IL, COMMAND, DUTY, VGE, GATE = (
    'V["out","0"]', 'I["L1"]', 'Y["PWM1"]', 'D["PWM1"]', 'V["g","sw"]', 'G["Q1"]',
)


def write(path, value):
    path.write_text(json.dumps(value, ensure_ascii=False, indent=2, allow_nan=False), encoding="utf-8")


def read(path):
    return json.loads(path.read_bytes())


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def copy_case(source, destination):
    shutil.copytree(source, destination, ignore=shutil.ignore_patterns(".ddea_runs"))


def wired_buck(case, pi):
    """在新版接线示例中复现 G2 的功率级、载波、负载和 PI 实验条件。"""
    doc = read(WIRED / "closed_loop_buck.ddec")
    doc["projectId"] = "buck-coupled"
    exp = doc["experiment"]
    exp.update(endTime=.02, samplePeriod=1e-6, maxStep=1e-7)
    next(c for c in doc["components"] if c["id"] == "L1").update(value=1e-4, initialCurrent=1.)
    exp["drives"][0]["tickPeriod"] = 1e-7
    # 同时更新接线图及其可执行投影。两者不符时编译器应拒绝。
    for blocks in (exp["controls"], exp["wiring"]["components"]):
        parts = {b["id"]: b for b in blocks}
        parts["PI1"].update(initial=0., min=.05, max=.95, **pi)
        step = parts["LoadStep"]
        step.get("source", step).update(stepTime=.005, initialValue=12., finalValue=6.)
        if "PWM1" in parts:
            parts["PWM1"]["tickPeriod"] = 1e-7
    write(case / "buck_coupled.ddec", doc)


def check_edges(out):
    events = [json.loads(row) for row in (out / "events.jsonl").read_bytes().splitlines()]
    load = [e for e in events if e["source"] == "Load"]
    check(len(load) == 1 and math.isclose(load[0]["eventTime"], .005, rel_tol=0., abs_tol=1e-14)
          and (load[0]["left"], load[0]["right"], load[0]["unit"]) == (12., 6., "Ω"), "负载阶跃不符")
    commands = [e for e in events if e["source"] == "pwm.load"]
    driver = [e for e in events if e["source"] == "gate.PWM1"]
    switch = [e for e in events if e["source"] == "gate.Q1"]
    check(len(events) == 10001 and len(commands) == 2000 and len(driver) == len(switch) == 4000,
          "新版载波装载或物理门极事件数量有误")
    for k, pulse in enumerate(commands):
        check(pulse["drive"] == "PWM1" and pulse["period"] == 100 and 0 < pulse["right"] < 100
              and abs(pulse["eventTime"] - k * 1e-5) < 1e-14, f"第 {k} 拍载波计数不符")
        for edge in (0, 1):
            expected = (100 * k + edge * pulse["right"]) * 1e-7
            for e in (driver[2*k + edge], switch[2*k + edge]):
                check((e["left"], e["right"]) == (edge, 1 - edge) and abs(e["eventTime"] - expected) < 1e-14,
                      f"第 {k} 拍门极时刻或方向不符，{e}")
    return commands


class Gate:
    def __init__(self, work):
        self.work = work
        self.report = {"ok": False, "scope": "Windows x64 software only", "hardware": "unverified",
                       "commands": [], "evidence": str(work)}

    def command(self, *args, expected=0, env=None):
        cmd = subprocess.list2cmdline(args)
        print(">", cmd, flush=True)
        commands = self.report["commands"]
        prefix = f"{len(commands) + 1:02d}"
        entry = {"command": cmd, "expected": expected, "stdout": prefix + ".out", "stderr": prefix + ".err"}
        commands.append(entry)
        with (self.work / entry["stdout"]).open("wb") as out, (self.work / entry["stderr"]).open("wb") as err:
            p = subprocess.run(args, cwd=ROOT, env=dict(env or os.environ, PYTHONUTF8="1"),
                               stdout=out, stderr=err, timeout=1800)
        entry["exit"] = p.returncode
        check(p.returncode == expected, f"exit {p.returncode}: {cmd}; see {self.work / prefix}.out / .err")
        return self.work / entry["stdout"]

    def invoke(self, *args):
        return read(self.command(*args))

    def negative_cases(self):
        case = self.work / "negative"
        copy_case(TESTS / "platform/p3", case)
        root = case / "root.ddec"
        child = case / "block.ddea"
        failures = {}
        for code in ("reference.cycle", "connection.port", "connection.unit", "trust.denied"):
            doc = read(TESTS / "platform/p3" / child.name)
            if code == "reference.cycle":
                doc["instances"] = [dict(instanceId="nested", targetProjectId="p3-root",
                                         relativePath=root.name, interfaceVersion="1.0")]
            elif code == "connection.port":
                doc["ports"].pop(0)
            elif code == "connection.unit":
                doc["ports"][0]["unit"] = "A"
            else:
                root, child = case / "two_cells.ddec", case / "cell.ddec"
                shutil.copyfile(WIRED / root.name, root)
                doc = read(WIRED / child.name)
                doc["components"][0]["type"] = "UnknownController"
            write(child, doc)
            denied = code == "trust.denied"
            output = self.work / "denied-run"
            command = ("run", root, "--out", output) if denied else ("validate", root)
            log = self.command(CLI, *command, expected=5 if denied else 2)
            result = json.loads(log.read_bytes() or log.with_suffix(".err").read_bytes())
            check(not output.exists() and any(d["code"] == code and d["pointer"] for d in result["diagnostics"]),
                  f"missing {code} rejection: {result}")
            failures[code] = result["diagnostics"]
        legacy = self.work / "legacy"
        copy_case(BUCK, legacy)
        for name in ("buck_coupled.ddec", "buck_circuit_entry.ddec", "buck_control_entry.ddea"):
            entry = legacy / name
            original = digest(entry)
            for cmd in [("validate", entry), ("compile", entry, "--target", "L1"), ("run", entry, "--out", output)]:
                result = read(self.command(CLI, *cmd, expected=2))
                check(result["diagnostics"][0]["code"] == "circuit.wiring_version"
                      and not output.exists() and original == digest(entry), f"旧工程入口未正确拒绝，{name}")
                failures.setdefault("circuit.wiring_version", []).append(result["diagnostics"][0])
        return failures

    def siblings(self):
        case = self.work / "siblings"
        copy_case(TESTS / "platform/p3", case)
        template = case / "block.ddea"
        before = digest(template)
        out = self.work / "accumulator"
        run = self.invoke(CLI, "run", case / "entry.ddea", "--out", out)
        data = [f["values"] for f in frames(out)]
        check(run["S"] == run["D"] == 4 and not run["simulated"] and before == digest(template),
              "sibling source or execution identity changed")
        check(data == [{"left/out": x, "right/out": y} for x, y in [(3, 2), (9, 6), (6, 4), (6, 4)]],
              "accumulator states were not isolated")
        return {"templateSHA256": before, "samples": data, "digest": run["digest"]}

    def buck(self, case, tag, pi):
        wired_buck(case, pi)
        baseline = None
        paths = []
        expected = {VOUT, IL, COMMAND, DUTY, VGE, GATE}
        for side, ext in [("circuit", "ddec"), ("control", "ddea")]:
            source = case / f"buck_{side}_entry.{ext}"
            identity = self.invoke(CLI, "validate", source)
            plan = self.invoke(CLI, "compile", source, "--target", "L1")
            controller = next(c for c in plan["controls"] if c["id"] == "PI1")
            check(plan["wiringVersion"] == 2 and plan["digest"] == identity["digest"]
                  and plan["samples"] == 20001 and {c["id"] for c in plan["channels"]} == expected
                  and all(controller[k] == v for k, v in pi.items())
                  and controller["inputs"] == ["Error"] and plan["drives"][0]["control"] == "PI1",
                  "编译计划与接线、采样周期或 PI 参数不符")
            out = self.work / f"{tag}-{side}"
            run = self.invoke(CLI, "run", source, "--out", out)
            check(run["executor"] == "worker" and run["simulated"] and run["workload"] == "circuit-l1"
                  and run["S"] == run["D"] == 20001 and run["digest"] == plan["digest"]
                  and run["planDigest"] == plan["planDigest"] and run["channels"] == plan["channels"],
                  f"incorrect L1 execution: {run}")
            worker = read(out / "manifest.json")["worker"]
            check(worker["planDigest"] == plan["planDigest"] and worker["channels"] == plan["channels"],
                  "工作进程未采用冻结的接线计划")
            plan.pop("source")
            if baseline:
                check(plan == baseline, "双入口编译计划不一致")
            baseline = plan
            paths.append(out)
        a, b = paths
        check((a / "events.jsonl").read_bytes() == (b / "events.jsonl").read_bytes(), "event log mismatch")
        pulses = check_edges(a)
        for k, frame in enumerate(frames(a)):
            values = frame["values"]
            check(set(values) == expected and all(map(math.isfinite, values.values()))
                  and values[GATE] == float(values[VGE] > 5.) and values[VGE] in (0., 15.),
                  f"第 {k} 帧的测量通道或门极差分电压不符")
            if k % 10 == 0 and k < 20000:
                ticks = math.floor(values[COMMAND] * 100 + .5)
                check(ticks == pulses[k // 10]["right"] and values[DUTY] == ticks / 100,
                      f"第 {k} 帧的 PWM 指令与载波装载不符")
        diff = self.invoke(DIFF, a, b, "--check-metrics", "--json")
        counts = {x["signalId"]: x["comparedPoints"] for x in diff["waveformSummary"]}
        check(diff["passed"] and diff["equivalent"] and diff["eventCount"]["baseline"] == 10001
              and counts == {signal: 20001 for signal in expected}
              and all(x["maxAbsError"] == 0 for x in diff["waveformSummary"]), "entry waveforms differ")
        replay = self.invoke(CLI, "replay", b, "--out", self.work / f"{tag}-replay")
        check(replay["match"] and replay["S"] == replay["D"] == 20001
              and replay["planDigest"] == baseline["planDigest"] and replay["channels"] == baseline["channels"],
              "frozen replay failed")
        return {"digest": baseline["digest"], "pi": pi, "points": counts, "events": diff["eventCount"],
                "maxAbsError": 0, "replay": replay, "signals": diff["metricsComparison"]["signals"]}

    def v06(self):
        case = self.work / "coupled"
        case.mkdir()
        for name in ("buck_control_entry.ddea", "buck_circuit_entry.ddec"):
            shutil.copyfile(BUCK / name, case / name)
        self.fixture_digest = digest(WIRED / "closed_loop_buck.ddec")
        self.report["V06"] = dict(negative=self.negative_cases(), siblings=self.siblings(),
                                  baseline=self.buck(case, "base", dict(kp=0.01, ki=10., bias=0.5)))

    def v07(self, cases):
        design = read(TESTS / "control/c3/buck.json")
        del design["derivative"], design["prewarp_rad_s"]
        design.update(kp=0.02, method="zoh", multirate={"window_s": 0.001, "rates": [
            {"id": "pwm", "period_s": 1e-5}, {"id": "outer", "period_s": 2e-4}]})
        source = self.work / "design.json"
        write(source, design)
        result = self.invoke(CLI, "tune", source)
        pi = result["l1_pi"]
        check(math.isclose(pi["kp"], 0.0199, abs_tol=1e-14) and math.isclose(pi["ki"], 10.) and pi["bias"] == .5,
              "incorrect ZOH to integrate-first PI mapping")
        rates = {r["id"]: r["ticks_ps"] for r in result["multirate"]["rates"]}
        check(rates == {"pwm": list(range(0, 10**9, 10**7)), "outer": list(range(0, 10**9, 2 * 10**8))},
              "wrong half-open clock schedule")
        case = self.work / "coupled"
        tuned = self.buck(case, "tuned", pi)
        check(tuned["digest"] != self.report["V06"]["baseline"]["digest"], "PI edit had no effect")
        check(digest(WIRED / "closed_loop_buck.ddec") == self.fixture_digest, "闭环接线示例被覆盖")
        # Recompute the unsaturated ZOH command from actual L1 samples using
        # output-before-update (not the solver's integrate-first convention).
        integral = max_error = voltage_delta = 0.
        calls = 0
        for old, new in zip(frames(self.work / "base-circuit"), frames(self.work / "tuned-circuit"), strict=True):
            v = new["values"]
            voltage_delta = max(voltage_delta, abs(old["values"][VOUT] - v[VOUT]))
            # 终点只记录电气状态，PI 在半开区间的每个载波起点执行。
            if (new["s"] - 1) % 10 or new["s"] == 20001:
                continue
            check(abs(new["time"] - calls / design["switching_hz"]) < 1e-14, "PI 采样时刻有误")
            calls += 1
            error = 12 - v[VOUT]
            duty = design["duty"] + design["kp"] * error + integral
            check(0.05 < duty < 0.95, "L1 reached a nonlinear limit")
            max_error = max(max_error, abs(v[COMMAND] - duty))
            integral += design["ki"] * error / design["switching_hz"]
        check(calls == 2000 and max_error < 1e-12 and voltage_delta > 1e-3, "L0 to L1 transfer failed")
        self.report["V07"] = dict(tuned=tuned, triggers={k: len(v) for k, v in rates.items()}, calls=calls,
                                  input=source.name, maxDutyError=max_error, maxVoltageChange=voltage_delta)
        self.report["V07"]["cases"] = cases

    def v08(self):
        log = self.command(BIN / "ddea_llc.exe")
        output = self.work / "llc.json"
        shutil.copyfile(log, output)
        result = read(output)
        # The independent reader checks the complete grid, both gate sides,
        # every error bound and all observed edges against actual loads.
        audit = self.invoke(sys.executable, "-B", TESTS / "g2/llc/check.py", output)
        for side in ("high", "low"):
            verdicts = {p["fine"][side]["verdict"] for p in result["points"]}
            check(verdicts == {"Established", "Critical", "Failed"}, f"missing {side} ZVS class")
        smoke = self.work / "llc-scope.json"
        self.command(HOST, "--smoke", "--ui-dir", UI, "--fixture", output, "--smoke-report", smoke)
        view = read(smoke)
        check(view["ok"] and view["scopeRendered"] and view["fixtureId"] == "llc_pfm_synthetic"
              and view["signalCount"] == 10 and view["renderedVertexCount"] > 0
              and view["rawSampleCount"] >= 10 * audit["waveform"], "LLC scope not rendered")
        self.report["V08"] = dict(source=output.name, sha256=digest(output), **audit,
                                  boundaries=result["boundaries"], scope=view)

    def rust_tests(self, *args, env=None):
        log = self.command("cargo", "test", "--release", "--locked", *args, env=env)
        text = log.read_text(encoding="utf-8")
        counts = re.findall(r"test result: ok\. (\d+) passed; 0 failed; (\d+) ignored", text)
        check(counts, "no Rust test results")
        passed, ignored = (sum(int(n) for n in part) for part in zip(*counts))
        return passed, ignored, text

    def run(self, cpp_cli):
        # Desktop tests need a real worker. Cargo may relink the product bins
        # with dev dependencies, so restore Release before recording identities.
        build = ("cargo", "build", "--workspace", "--release", "--locked")
        self.command(*build)
        passed, ignored, text = self.rust_tests("--workspace", "--", "--show-output")
        # 外部依赖用例须逐名核对，不能让新增的跳过项掩盖回归。
        external = {
            "cpp_round_trip",
            "real_callback_waveforms_have_expected_values_and_signs",
            "real_bad_circuits_do_not_publish_partial_results",
            "official_win46_rejects_startup_files_and_modified_dependencies",
            "real_solver_can_be_killed_and_reaped",
            "window::tests::verified_pi_record_and_inconsistent_sides",
        }
        skipped_names = set(re.findall(r"^test (\S+) \.\.\. ignored\b", text, re.MULTILINE))
        # PCB 专项另跑真实板大网格、外部求解器和重放。样例刷新会写源文件，禁止在常规门禁中执行。
        pcb_special = {
            "v15_large_strip", "v15_running_cancel", "t04_eka",
            "t15_eka", "t15_eka_moved", "t23_eka_output", "rebuild_eka_examples",
            "v36_p4_export", "v37_p4_export", "pcb::experiment::window::tests::v37_real_run",
        }
        expected = external | pcb_special
        check(ignored == len(expected) and skipped_names == expected,
              f"跳过的测试与外部依赖及 PCB 专项清单不符，{ignored} 项，差异 {sorted(skipped_names ^ expected)}")
        self.report["pcbSeparateTests"] = sorted(pcb_special)
        cases = [json.loads(line.removeprefix("V07 ")) for line in text.splitlines() if line.startswith("V07 {")]
        required = {"first_order", "algebraic", "buck_pid", "tr_bdf2_rc_pi", "archived_dual_entry"}
        check(required <= {c["case"] for c in cases} and
              {c["method"] for c in cases if c["case"] == "buck_pi"} == {"zoh", "tustin"},
              "missing V07 numerical evidence")
        self.command(*build)
        artifacts, report = self.run_artifacts(cases, cpp_cli)
        if cpp_cli:
            cross = report.parent / "cross-check.json"
            check(len(read(cross)) == 5, "incomplete C++ mode comparison")
            self.report["crossCheck"] = str(cross)
            env = dict(os.environ, DDEA_CPP_RECORD=str(report.parent / "cpp-pi"))
            extra_passed, skipped, text = self.rust_tests("-p", "ddea-record", "--test", "interop", "--", "--ignored", env=env)
            check((extra_passed, skipped) == (1, 0) and "cpp_round_trip ... ok" in text, "missing C++ replay")
            passed += extra_passed
            ignored -= extra_passed
            skipped_names.remove("cpp_round_trip")
        self.report["rust"] = {"passed": passed, "ignored": ignored, "ignoredTests": sorted(skipped_names)}
        for p in artifacts:
            check(digest(p) == self.report["binaries"][p.name], f"binary changed during acceptance: {p}")
        self.report["ok"] = True

    def run_artifacts(self, cases, cpp_cli=None):
        """实跑程序级用例。构建和 Rust 测试由完整 G2 入口执行。"""
        artifacts = [CLI, DIFF, HOST, BIN / "ddea_worker.exe", BIN / "ddea_llc.exe", BIN / "ddea_g1_firmware.dll",
                     BIN / "g1_variants.exe", BIN / "app_snapshot_seed.exe",
                     BIN / "ddea_spice.exe", BIN / "ddea_cblock_runner.exe"]
        self.report["binaries"] = {p.name: digest(p) for p in artifacts}
        self.v06()
        self.v07(cases)
        self.v08()
        for suite in ("webview2_a3", "webview2_g2"):
            log = self.command(sys.executable, "-B", ROOT / f"crates/desktop/tests/{suite}.py", "-v",
                               env=dict(os.environ, DDEA_DESKTOP_HOST=str(HOST)))
            text = log.with_suffix(".err").read_text(encoding="utf-8")
            count = re.search(r"Ran ([1-9]\d*) tests? in", text)
            check(count and text.strip().endswith("OK"), f"empty or skipped UI suite: {suite}")
            self.report[suite] = int(count[1])
        extra = ["--cpp-cli", cpp_cli] if cpp_cli else []
        log = self.command(sys.executable, "-B", ROOT / "tools/verify_rust.py", "--bin", BIN, *extra)
        path = next(line.removeprefix("Evidence: ") for line in log.read_text(encoding="utf-8").splitlines()
                    if line.startswith("Evidence: "))
        report, = Path(path).glob("g1-*/report.json")
        check(read(report)["ok"], "G1 did not pass")
        self.report["G1"] = str(report)
        return artifacts, report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpp-cli", type=Path, help="also check original G1 binaries and legacy records")
    args = parser.parse_args()
    base = ROOT / "target/acceptance"
    base.mkdir(parents=True, exist_ok=True)
    gate = Gate(Path(tempfile.mkdtemp(prefix="g2-", dir=base)))
    print("Evidence:", gate.work, flush=True)
    try:
        gate.run(args.cpp_cli.resolve() if args.cpp_cli else None)
    except Exception as error:
        gate.report["failure"] = str(error)
        raise
    finally:
        write(gate.work / "report.json", gate.report)
    print("PASS: G2 software gate", gate.work)


if __name__ == "__main__":
    main()
