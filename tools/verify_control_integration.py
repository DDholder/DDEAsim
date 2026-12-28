"""分阶段复核控制引擎，每次建立独立的证据目录。"""

import argparse
import math
import os
from pathlib import Path
import platform
import shutil
import sys
import tempfile
import traceback

from control_evidence import ROOT, check, digest, invoke, read, write


WIRED_CASES = {"closed_loop_buck": 5001, "adc_isr_pwm": 801, "overcurrent_protection": 1001}
FIXTURES = ROOT / "tests/app/fixtures"
LEGACY = FIXTURES / "a3/v06_buck_coupled/buck_coupled.ddec"


def build(work, target):
    cargo = ("--release", "--locked", "--offline", "--target-dir", target)
    invoke(work, "build-cli", "cargo", "build", *cargo, "-p", "ddea-cli",
           "--bin", "ddea", "--bin", "ddea_worker", timeout=900)
    invoke(work, "build-meter", "cargo", "build", *cargo, "-p", "ddea-compiler",
           "--example", "control_baseline", timeout=900)
    out = invoke(work, "reference", "cargo", "test", *cargo, "-p", "ddea-control",
                 "--test", "unified_baseline", "--", "--nocapture", timeout=900)
    log = out.read_text(encoding="utf-8")
    for name in ("uc01_pi_recovers_on_the_first_reverse_sample", "uc01_c3_reset_preserves_the_other_instance"):
        check(name + " ... ok" in log, f"未找到参考测试结果 {name}")
    return target / "release/ddea.exe"


def fingerprints(cli):
    files = (cli, cli.with_name("ddea_worker.exe"), cli.with_name("ddea_g1_firmware.dll"),
             cli.parent / "examples/control_baseline.exe")
    return {p.name: digest(p) for p in files}


def inventory(stage):
    paths = [ROOT / n for n in ("Cargo.lock", "pnpm-lock.yaml", "Cargo.toml",
             "crates/control/tests/unified_baseline.rs", "crates/compiler/examples/control_baseline.rs",
             "ui/packages/canvas/tests/control_baseline.test.ts", "tools/verify_control_integration.py",
             "tools/verify_g3.py", "tools/verify_p4.py", "tools/verify_rust.py", "tools/topology_scale.py",
             "tools/recalc_a2.py", "tools/control_evidence.py", "tests/pcb/studies/eka-buck.ddec")]
    paths.extend((ROOT / "tools").glob("control_baseline_*.py"))
    paths.extend((ROOT / "crates").glob("*/Cargo.toml"))
    paths.extend((ROOT / "crates").glob("*/build.rs"))
    paths.extend(p for p in (ROOT / "crates/control/firmware").rglob("*") if p.is_file())
    paths.extend((ROOT / "crates").glob("*/src/**/*.rs"))
    if stage == "wired":
        paths.extend(ROOT / name for name in (
            "crates/compiler/tests/wired_signals.rs", "crates/compiler/tests/joint_continuous.rs",
            "crates/compiler/tests/joint_eka.rs", "tests/control/unified/continuous/rc-pi.ddec",
            "tests/control/unified/continuous/pi.ddea", "ui/packages/workbench/src/wiredSignals.ts"))
        paths.append(LEGACY)
        paths.extend(FIXTURES / f"wired/{name}.ddec" for name in WIRED_CASES)
        return {p.relative_to(ROOT).as_posix(): digest(p) for p in sorted(paths)}
    paths.extend((ROOT / "ui/packages/canvas/src").rglob("*.ts"))
    if stage != "U0":
        paths.extend(ROOT / name for name in (
            "crates/project/src/control_capabilities.json", "tools/control_static_acceptance.py",
            "tests/app/fixtures/a3/cycle/node_a.ddec", "tests/app/fixtures/a3/cycle/node_b.ddea",
            "crates/project/tests/control_plan.rs", "crates/cli/tests/control_plan.rs",
            "crates/compiler/tests/topology.rs", "ui/packages/workbench/tests/controlInspection.test.tsx"))
        paths.extend((ROOT / "ui/packages/workbench/src").rglob("*.ts*"))
    if stage >= "U2":
        paths.extend(ROOT / name for name in (
            "tools/control_independent_acceptance.py", "crates/control/tests/unified_machine.rs",
            "crates/cli/tests/control_execution.rs", "crates/record/tests/control.rs",
            "crates/app/tests/independent_control.rs", "ui/packages/workbench/tests/controlRun.test.tsx"))
    if stage >= "U3":
        paths.extend(ROOT / name for name in (
            "tools/control_model_vectors.py", "tools/control_tuning_acceptance.py",
            "crates/control/tests/unified_models.rs", "crates/control/tests/loop_analysis.rs",
            "crates/control/tests/c3.rs", "crates/app/tests/control_tuning.rs",
            "tests/control/c3/buck.json", "ui/packages/workbench/tests/controlTuning.test.tsx",
            "ui/packages/workbench/tests/tuning_v07.test.ts", "ui/packages/workbench/tests/circuitAnalysis.test.ts",
            "ui/packages/workbench/tests/workbench_components.test.tsx"))
        case = ROOT / "tests/app/fixtures/a3/v06_buck_coupled"
        paths.extend(case / name for name in ("buck_coupled.ddec", "buck_pi.ddea", "buck-model.json"))
    if stage >= "U4":
        joint = ROOT / "tests/control/unified/joint"
        check(read(joint / "buck.ddec")["projectId"] == "joint-buck", "U4 原始反馈电路被替换")
        paths.extend(ROOT / name for name in (
            "tools/control_joint_acceptance.py", "crates/record/tests/joint.rs",
            "crates/compiler/tests/joint_continuous.rs", "crates/compiler/tests/dynamics.rs",
            "crates/compiler/tests/joint_instances.rs", "crates/compiler/tests/joint_eka.rs",
            "crates/app/tests/joint_record.rs", "crates/cli/tests/p3.rs",
            "ui/packages/workbench/tests/jointControl.test.tsx"))
        paths.extend((ROOT / "tests/platform/p3").glob("*.dde*"))
    if stage >= "U5":
        paths.extend(ROOT / name for name in (
            "tools/control_hardware_acceptance.py", "crates/control/tests/unified_interrupt.rs",
            "crates/control/tests/v03.rs", "crates/compiler/tests/hardware.rs",
            "crates/compiler/tests/joint_protection.rs", "crates/kernel/tests/feedback_stop.rs",
            "crates/kernel/tests/v02.rs", "crates/kernel/tests/transient_bounds.rs", "crates/kernel/tests/n2.rs",
            "crates/record/tests/hardware.rs", "crates/app/tests/hardware_record.rs",
            "ui/packages/workbench/tests/hardwareControl.test.tsx"))
    if stage >= "U6":
        paths.extend(ROOT / name for name in (
            "tools/control_native_acceptance.py", "crates/control/tests/v04.rs",
            "crates/app/tests/native_circuit.rs", "crates/app/tests/native_header.rs",
            "tests/control/unified/joint/native.c", "tests/control/unified/joint/native.h",
            "ui/packages/workbench/tests/cblockVectors.test.tsx", "ui/packages/workbench/tests/a4_panels.test.tsx"))
    if stage >= "U7":
        paths.extend(ROOT / name for name in (
            "tools/control_study_acceptance.py", "tools/control_llc_check.py", "tools/control_pfc_check.py",
            "crates/record/tests/study.rs", "crates/cli/tests/p4.rs", "crates/compiler/tests/pfc.rs",
            "crates/app/tests/g3_batch.rs", "ui/packages/workbench/tests/g3_batch.test.tsx",
            "ui/packages/workbench/tests/studyRecord.test.tsx"))
        paths.extend((ROOT / "tests/g3/pfc").glob("*.json"))
    if stage >= "U8":
        check(read(joint / "injection-buck.ddec")["projectId"] == "joint-injection-buck" and
              all(read(f)["project"] == ("light.ddec" if f.stem == "injection-light" else "injection-buck.ddec")
                  for f in joint.glob("injection*.json")), "U8 扫频样例不能覆盖 U4 反馈电路")
        paths.extend(ROOT / name for name in (
            "tools/control_injection_check.py", "tools/control_injection_acceptance.py",
            "crates/control/tests/l1_injection.rs", "crates/compiler/tests/l1_injection.rs",
            "crates/app/tests/sweep_uc28.rs", "crates/app/tests/g3_sweep.rs",
            "ui/packages/workbench/tests/studySweep.test.tsx", "ui/packages/workbench/tests/g3_sweep.test.tsx"))
    if stage == "U9":
        paths.extend(ROOT / name for name in (
            "tools/control_legacy_check.py", "tools/control_performance.py", "tools/verify_control_candidate.py",
            "tools/verify_g2.py", "tools/verify_control_artifacts.py",
            "packaging/build_bundles.ps1", "packaging/verify_bundles.py",
            "packaging/使用说明.txt", "crates/control/tests/uc29_cache.rs", "crates/compiler/tests/uc29_cache.rs",
            "ui/packages/workbench/tests/upgradeCopy.test.tsx", "ui/packages/workbench/tests/jointSetup.test.tsx",
            "ui/packages/workbench/tests/controlTemplate.test.tsx",
            "ui/packages/workbench/tests/controlTemplateNative.test.mjs", "tools/control_portable_check.py",
            "pnpm-workspace.yaml"))
        paths.extend((ROOT / "crates/desktop/tests").glob("webview2*.*"))
        paths.extend((ROOT / "ui/packages").glob("*/src/**/*.*"))
        paths.extend((ROOT / "ui/packages").glob("*/package.json"))
    paths.extend(p for p in (ROOT / "tests/control/unified").rglob("*")
                 if p.suffix in {".ddec", ".ddea", ".json"} and ".ddea_runs" not in p.parts)
    return {p.relative_to(ROOT).as_posix(): digest(p) for p in sorted(paths)}


def tuning(out):
    canvas = ROOT / "ui/packages/canvas"
    source = ROOT / "tests/control/unified/tuning-selection.json"
    shutil.copyfile(source, out / source.name)
    result = out / "selection.json"
    invoke(out, "vitest", "node", "node_modules/vitest/vitest.mjs", "run",
           "tests/control_baseline.test.ts", cwd=canvas,
           env={**os.environ, "DDEA_U0_TUNING_RESULT": str(result)})
    rows = read(result)
    selected = [[r["controllerId"], r["plantId"]] for r in rows]
    check(selected == [["piA", "plantA"], ["piB", "plantB"], ["piB", "V07"]],
          "旧版选择器未复现整定对象身份")
    return {"sourceSha256": digest(source), "selection": selected,
            "reference": "旧版按数组首项提取，缺少对象时使用示例。新入口应阻断歧义。"}


def baseline(work, target, report):
    import control_baseline_perf as perf
    import control_baseline_plants as plants
    import control_baseline_replay as replay
    import control_baseline_vectors as vectors

    cli = build(work, target)
    report["binaries"] = fingerprints(cli)
    for key, test in (("vectors", vectors.run), ("tuning", None), ("plants", plants.run),
                      ("performance", perf.run), ("replay", replay.run)):
        folder = work / key
        folder.mkdir()
        print(f"执行 U0 分项 {key}", flush=True)
        result = test(ROOT, cli, folder) if test else tuning(folder)
        if key == "replay":
            check(result["ok"] and len(result["cases"]) >= 7, "旧执行器覆盖不完整")
        write(folder / "result.json", result)
        report["results"][key] = result
    check(report["binaries"] == fingerprints(cli), "执行期间构建产物发生变化")
    report["checks"] = {"UC01": "通过", "UC02": "通过"}


def verify_wired_trace(name, rows):
    values = [r["values"] for r in rows]
    events = [e for r in rows for e in r["events"]]
    if name == "closed_loop_buck":
        # 每个载波起点按 10 µs 周期独立计算 PI，终点不再采样。
        state = 0.5
        for i, v in enumerate(values):
            if i % 50 == 0 and i < len(values) - 1:
                error = 12 - v['V["out","0"]']
                state += error * 10 * 1e-5
                duty = min(0.95, max(0, state + 0.01 * error))
            check(abs(v['Y["PWM1"]'] - duty) < 1e-10 and abs(v['D["PWM1"]'] - duty) < 1e-10,
                  f"第 {i + 1} 帧的 PI 指令或 PWM 装载错误")
            check(abs(v['V["g","sw"]'] - 15 * v['G["Q1"]']) < 1e-9, "高侧门极与实测差分电压不符")
        check(values[-1]['I["L1"]'] > 1 and duty > 0.51, "闭环未响应负载变化")
    elif name == "adc_isr_pwm":
        for key, delay in (("adc.trigger", 0), ("adc.latch", 1e-7), ("adc.ready", 3e-7),
                           ("isr.start", 3e-7), ("isr.write", 1.1e-6), ("pwm.load", 0)):
            seq = [e for e in events if e["source"] == key]
            check(len(seq) == 4 and all(abs(e["eventTime"] - (i * 1e-5 + delay)) < 1e-15
                                        for i, e in enumerate(seq)), f"{key} 时刻或次数不正确")
        check([(e["period"], e["right"]) for e in events if e["source"] == "pwm.load"]
              == [(100, 0), (100, 60), (100, 60), (100, 35)], "PWM 装载拍数错误")
        check(values[405]['Y["ADC1"]'] == 0.6 and values[406]['Y["ADC1"]'] == 89 / 255
              and values[421]['Y["ISR1"]'] == 0.6 and values[422]['Y["PWM1"]'] == 89 / 255
              and values[599]['D["PWM1"]'] == 0.6 and values[600]['D["PWM1"]'] == 0.35,
              "ADC 量化、ISR 写入或载波延迟装载错误")
    elif name == "overcurrent_protection":
        off = [e for e in events if e["source"] in ("gate.PWM1", "gate.Q1") and e["right"] == 0]
        check([e["source"] for e in off] == ["gate.PWM1", "gate.Q1"]
              and abs(off[0]["eventTime"] - 5.1e-6) < 1e-15
              and abs(off[1]["eventTime"] - off[0]["eventTime"] - 1e-7 * math.log(3)) < 1e-10,
              "过流关断与门极 RC 衰减越过阈值的时刻不符")
        check(values[499]['I["A1"]'] == 1 and values[500]['I["A1"]'] == 3
              and values[510]['G["Q1"]'] == 1 and all(v['Y["Permit"]'] == 0 for v in values[510:])
              and all(v['G["Q1"]'] == v['I["A1"]'] == 0 for v in values[521:]), "保护动作或保持状态错误")


def wired(work, target, report, runtime):
    from verify_rust import frames

    report["scope"] = "新版接线控制专项，含连续求解数值对照，不计入 U0 至 U8 验收"
    cargo = ("--release", "--locked", "--offline", "--target-dir", target)
    out = invoke(work, "reference", "cargo", "test", *cargo, "-p", "ddea-compiler",
                 "--test", "wired_signals", "--test", "joint_continuous", "--test", "joint_eka", timeout=900)
    log = out.read_text(encoding="utf-8")
    for name in ("adc_interrupt_and_pwm_keep_separate_appointments", "comparison_disables_source_between_carrier_edges",
                 "uc15_rc_pi_in_both_stages_and_half_steps", "uc19_eka_half_step_and_passive_probe"):
        check(name + " ... ok" in log, f"未找到数值对照结果 {name}")
    if runtime is None:
        invoke(work, "build-cli", "cargo", "build", *cargo, "-p", "ddea-cli",
               "--bin", "ddea", "--bin", "ddea_worker", timeout=900)
        runtime = target / "release"
    cli = runtime.resolve() / "ddea.exe"
    binaries = (cli, cli.with_name("ddea_worker.exe"))
    report["binaries"] = {p.name: digest(p) for p in binaries}
    rejected = read(invoke(work, "legacy", cli, "run", LEGACY, "--out", work / "legacy", expected=2))
    check(rejected["ok"] is False and rejected["diagnostics"][0]["code"] == "circuit.wiring_version"
          and not (work / "legacy").exists(), "旧版联合工程未在执行前被拒绝")
    for name, samples in WIRED_CASES.items():
        folder = work / name
        folder.mkdir()
        path = FIXTURES / f"wired/{name}.ddec"
        plan = read(invoke(folder, "compile", cli, "compile", path, "--target", "L1", "--explain"))
        job = read(invoke(folder, "run", cli, "run", path, "--out", folder / "run"))
        replay = read(invoke(folder, "replay", cli, "replay", folder / "run", "--out", folder / "replay"))
        rows = list(frames(folder / "run"))
        check(job["S"] == job["D"] == plan["samples"] == len(rows) == samples and job["simulated"]
              and job["planDigest"] == plan["planDigest"] and job["channels"] == plan["channels"]
              and replay["match"] and replay["simulated"] and rows == list(frames(folder / "replay")),
              f"{name} 的执行计划、记录或重放不一致")
        verify_wired_trace(name, rows)
        report["results"][name] = {"samples": samples, "planDigest": plan["planDigest"], "replay": True}
    check(report["binaries"] == {p.name: digest(p) for p in binaries}, "执行期间构建产物发生变化")
    report["checks"] = {name: "通过" for name in (*WIRED_CASES, "旧版拒绝", "连续求解数值对照")}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--stage", choices=[f"U{i}" for i in range(9)] + ["wired"], required=True,
                        help="本次要验证的阶段，wired 为独立的新版接线专项")
    parser.add_argument("--target-dir", type=Path, default=Path("target/control-unified"),
                        help="独立的 Cargo 构建目录")
    parser.add_argument("--runtime", type=Path, help="接线专项使用的已打包程序目录，包含 ddea.exe 和 ddea_worker.exe")
    args = parser.parse_args()
    if args.runtime and args.stage != "wired":
        parser.error("--runtime 仅适用于接线专项。")
    dest = ROOT / "target/acceptance"
    dest.mkdir(exist_ok=True, parents=True)
    work = Path(tempfile.mkdtemp(prefix=f"control-{args.stage}-", dir=dest))
    print(f"本次验收目录 {work}", flush=True)
    report = {"ok": False, "stage": args.stage, "checks": {}, "results": {},
              "system": platform.platform(), "python": platform.python_version(),
              "base": "fa0e809e83a4b806a439aa1c551758507d1f1790",
              "scope": "控制重构软件专项，不含外部求解器、厂商模型和实物校准"}
    try:
        for name, cmd in {"head": ["git", "rev-parse", "HEAD"], "rust": ["rustc", "-Vv"],
                          "cargo": ["cargo", "--version"], "node": ["node", "--version"]}.items():
            report[name] = invoke(work, name, *cmd).read_text(encoding="utf-8").strip()
        before = inventory(args.stage)
        write(work / "sources.json", before)
        report["sourcesSha256"] = digest(work / "sources.json")
        if args.stage == "wired":
            wired(work, args.target_dir.resolve(), report, args.runtime)
        elif args.stage == "U0":
            baseline(work, args.target_dir.resolve(), report)
        elif args.stage == "U1":
            import control_static_acceptance
            control_static_acceptance.run(work, args.target_dir.resolve(), report)
        elif args.stage == "U2":
            import control_independent_acceptance
            control_independent_acceptance.run(work, args.target_dir.resolve(), report)
        elif args.stage == "U3":
            import control_tuning_acceptance
            control_tuning_acceptance.run(work, args.target_dir.resolve(), report)
        elif args.stage == "U4":
            import control_joint_acceptance
            control_joint_acceptance.run(work, args.target_dir.resolve(), report)
        elif args.stage == "U5":
            import control_hardware_acceptance
            control_hardware_acceptance.run(work, args.target_dir.resolve(), report)
        elif args.stage == "U6":
            import control_native_acceptance
            control_native_acceptance.run(work, args.target_dir.resolve(), report)
        elif args.stage == "U7":
            import control_study_acceptance
            control_study_acceptance.run(work, args.target_dir.resolve(), report)
        else:
            import control_injection_acceptance
            control_injection_acceptance.run(work, args.target_dir.resolve(), report)
        check(inventory(args.stage) == before, "验收过程中相关源码或测试输入发生变化，须重新冻结")
        report["ok"] = True
    except Exception as exc:
        report["error"] = str(exc)
        report["checks"] = {}
        (work / "error.log").write_text(traceback.format_exc(), encoding="utf-8")
        print(f"验收失败，{exc}", file=sys.stderr)
    finally:
        write(work / "report.json", report)
    if report["ok"]:
        print(f"{args.stage} 通过，汇总文件 {work / 'report.json'}")
    return 0 if report["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
