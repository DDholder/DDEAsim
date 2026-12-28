"""UC01 的真实功率级参考。保留正式 L1 与专项 PFC 两种不同的记录边界。"""

import math
from pathlib import Path
import shutil

from control_evidence import check, digest, invoke, read, write
from verify_g3 import check_trace


def pfc(root, cli, out):
    results = {}
    for name in ("warm", "cold", "fault"):
        fixture = out / (name + ".json")
        shutil.copyfile(root / "tests/g3/pfc" / fixture.name, fixture)
        raw = read(invoke(out, name, cli, "g3-pfc", fixture))
        check(raw["ok"] and raw["scope"] == "closed-loop-pfc", f"{name} 缺少 PFC 闭环记录")
        summary = check_trace(raw, name)
        if name == "warm":
            check(abs(summary["spectrum"]["thdPercent"] - 6.8046527141) < 1e-7,
                  "原暖态基线的 THD 已改变，请核对电流采样与双环参数")
        summary["inputSha256"] = digest(fixture)
        results[name] = summary
    invalid = read(invoke(out, "invalid-pfc", cli, "g3-pfc",
                          root / "tests/control/c4/pfc.json", expected=2))
    check(not invalid["ok"], "控制侧回放输入不应被当成闭环功率级")
    return results


def frames(folder):
    result = []
    for path in sorted((folder / "waves").glob("*.json"), key=lambda p: int(p.name.split(".")[0])):
        if path.stem.isdecimal():
            result.extend(read(path)["frames"])
    check([f["s"] for f in result] == list(range(1, 802)), "双相电路帧号不连续")
    return result


def energy(model, frames):
    def storage(frame):
        total = 0.0
        for part in model["components"]:
            if part["type"] not in ("C", "L"):
                continue
            i = frame[f'I["{part["id"]}"]']
            if part["type"] == "L":
                total += 0.5 * part["value"] * i * i
            else:
                check(part["n"] == "0", "双相电路基准电容参考点改变")
                v = frame[f'V["{part["p"]}","0"]'] - part["esr"] * i
                total += 0.5 * part["value"] * v * v
        return total

    last = frames[-1]["values"]
    totals = {role: math.fsum(v for key, v in last.items() if key.startswith(f'E["{role}",'))
              for role in ("input", "load", "loss")}
    check(all(x > 0 for x in totals.values()), "缺失双相电路的输入、负载或损耗统计")
    delta = storage(last) - storage(frames[0]["values"])
    residual = totals["input"] - totals["load"] - totals["loss"] - delta
    check(abs(residual) < 1e-9, f"双相电路能量残差超出参考范围，残差 {residual} J")
    return {**totals, "storedDelta": delta, "residual": residual}


def eka(root, cli, out):
    fixture = out / "eka.ddec"
    shutil.copyfile(root / "tests/pcb/studies/eka-buck.ddec", fixture)
    model = read(fixture)
    check(model["experiment"]["maxStep"] == 5e-8, "双相电路初始步长已改变")
    full = out / "full"
    replay = out / "replay"
    half = out / "half"
    model["experiment"]["maxStep"] /= 2
    write(out / "half.ddec", model)
    for mode, source, dest in (("run", fixture, full), ("replay", full, replay),
                               ("run", out / "half.ddec", half)):
        receipt = read(invoke(out, dest.name, cli, mode, source, "--out", dest))
        manifest = read(dest / "manifest.json")
        check(receipt["ok"] and manifest["recordComplete"] and manifest["status"] == "completed"
              and manifest["S"] == manifest["D"] == 801, f"{dest.name} 记录不完整")
    a, b, c = (frames(folder) for folder in (full, replay, half))
    events = (full / "events.jsonl").read_bytes()
    check(len(events.splitlines()) == 158, "双相电路事件数错误")
    for dest in (replay, half):
        check((dest / "events.jsonl").read_bytes() == events, f"{dest.name} 事件与基线不符")
    signal = 'V["OUT","0"]'
    peak_diff = 0.
    for i, (base, second, finer) in enumerate(zip(a, b, c, strict=True)):
        check(base == second, f"重放首差在第 {i+1} 帧")
        check(base["time"] == finer["time"], f"减半步长后时钟首差在第 {i+1} 帧")
        values = base["values"]
        peak_diff = max(peak_diff, abs(values[signal] - finer["values"][signal]))
        for gate in ("hi1", "hi2", "lo1", "lo2"):
            ch = f'G["{gate}"]'
            check(values[ch] == finer["values"][ch], f"{gate} 在第 {i+1} 帧产生分歧")
        if i < 800:
            for phase in ("1", "2"):
                check(values[f'G["hi{phase}"]'] + values[f'G["lo{phase}"]'] == 1,
                      f"第 {i+1} 帧的第 {phase} 相驱动不互补")
            check(values['G["hi1"]'] != values['G["hi2"]'], f"第 {i+1} 帧的相位错误")
    mean = math.fsum(f["values"][signal] for f in a[:-1]) / 800
    check(abs(mean - 11.9981564767) < 1e-6 and peak_diff < 1e-6, "双相电路输出超出基线")
    return {"inputSha256": digest(fixture), "frames": len(a), "events": len(events.splitlines()),
            "channels": len(a[0]["values"]), "meanV": mean, "halfStepMaxDeltaV": peak_diff,
            "energyJ": energy(model, a), "firstReplayDifference": None}


def run(root: Path, cli: Path, out: Path) -> dict:
    return {"pfc": pfc(root, cli, out), "eka": eka(root, cli, out)}
