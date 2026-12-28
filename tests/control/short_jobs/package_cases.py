"""用便携包实跑联合控制、外设时序、专项批次和扫频，核对历史逐帧摘要。"""
import argparse
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools"))
import control_hardware_acceptance as hardware
import control_injection_acceptance as injection
import control_joint_acceptance as joint
import control_study_acceptance as study
from control_evidence import check, digest, invoke, read, write
from verify_control_candidate import NAME, freeze


def verify_reference(results, source, stage):
    report = read(source / "report.json")
    check(report["ok"] and report["stage"] == stage, f"{stage} 参考批次未通过。")
    ref = report["results"]["cases"]
    check(set(results) == set(ref), f"{stage} 用例集合改变。")
    for name, current in results.items():
        folder = source / name
        if stage == "U7":
            folder /= "record"
        check(current["frames"] == ref[name]["frames"] and
              current["digest"] == ref[name]["digest"] == digest(folder / "frames.jsonl"),
              f"{stage} 的 {name} 帧数或逐帧摘要与留存记录不一致。")
    return dict(cases=len(results), frames=sum(r["frames"] for r in results.values()),
                reference=digest(source / "report.json"))


def run(root, dest, u7, u8, report):
    bundle = root / "packages" / NAME
    archive = bundle.with_suffix(".zip")
    gate = read(root / "artifacts/report.json")
    files = freeze(bundle, archive, gate)
    check(read(root / "build.json")["zipSha256"] == digest(archive), "归档程序与构建回执不一致。")
    cli = bundle / "runtime/ddea.exe"
    report.update(zipSha256=digest(archive), binaries=gate["binaries"], scriptSha256=digest(Path(__file__)))
    for name in ("joint", "hardware", "study", "sweep"):
        (dest / name).mkdir()
    print("复算连续反馈、双实例、PI、PID、改接和双相电路。", flush=True)
    w = dest / "joint"
    rows = report["joint"] = dict(rc=joint.rc(cli, w))
    for mode in ("m2", "pid", "feedback", "dual"):
        rows[mode] = joint.coupled(cli, w, mode)
    (w / "eka").mkdir()
    rows["eka"] = joint.eka(ROOT, cli, w / "eka")
    print("复算时钟、整定、外设时序和保护。", flush=True)
    report["hardware"] = {name: test(cli, dest / "hardware") for name, test in (
        ("m3", hardware.clock), ("tuned", hardware.tuned), ("timing", hardware.timing),
        ("protection", hardware.monitor))}
    print("执行 LLC 和 PFC 的批量、单跑、重放及异常记录回归。", flush=True)
    data = report["study"] = dict(results={})
    study.matrix(dest / "study", cli, cli.with_name("ddea_llc.exe"), data)
    report["U7"] = verify_reference(data["results"]["cases"], u7, "U7")
    w = dest / "sweep"
    cases = report["sweep"] = dict(injection.single(w, cli, name) for name in
                                   ("basic", "extended", "plant", "closed", "limited", "light"))
    report["U8"] = verify_reference(cases, u8, "U8")
    replay = read(invoke(w, "rerun", cli, "replay", w / "basic", "--out", w / "again"))
    check(replay["replay"]["identical"] and replay["runId"] != cases["basic"]["runId"]
          and digest(w / "again/frames.jsonl") == cases["basic"]["digest"], "扫频完整重放不一致。")
    check(files == freeze(bundle, archive, gate) and report["zipSha256"] == digest(archive), "程序发生变化。")
    report["ok"] = True


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key, title in (("candidate", "候选构建根目录"), ("out", "新证据目录"),
                       ("u7", "专项参考批次"), ("u8", "扫频参考批次")):
        parser.add_argument("--" + key, type=Path, required=True, help=title)
    args = parser.parse_args()
    path = args.out.resolve()
    path.mkdir()
    result = dict(ok=False)
    try:
        run(args.candidate.resolve(), path, args.u7.resolve(), args.u8.resolve(), result)
        print("联合、外设与专项对照通过。", flush=True)
    except Exception as error:
        result["error"] = str(error)
        raise
    finally:
        write(path / "report.json", result)
