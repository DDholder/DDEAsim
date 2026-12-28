"""UC01 的 A–C。只验证历史通用 L1，独立参考和未来验收目标分列。"""

from __future__ import annotations

import math
from pathlib import Path

from control_evidence import check, digest, invoke, read, write


TOL = 1e-12
CASES = (
    "A", "A-zero", "A-lower", "A-long",
    "B", "B-implicit50", "B-explicit10", "B-explicit50",
    "C", "C-reversed", "C-phase",
)


def _input(fixtures: Path, case: str) -> dict:
    doc = read(fixtures / f"{case[0]}.ddec")
    exp = doc["experiment"]
    blocks = {b["id"]: b for b in exp["controls"]}
    if case == "A-zero":
        blocks["duty"]["initial"] = 0
    elif case == "A-lower":
        blocks["neg"]["value"] = 1
        blocks["err"]["initial"] = -1
        blocks["duty"]["initial"] = -0.45
    elif case == "A-long":
        blocks["err"]["period"] = 0.002
        exp["endTime"] = 0.0032
    elif case.startswith("B"):
        if case.endswith("50"):
            exp["samplePeriod"] = 0.00005
        if case.startswith("B-explicit"):
            blocks["delayed"]["period"] = 0.00001
    elif case == "C-reversed":
        exp["controls"].reverse()
        doc["components"].reverse()
    elif case == "C-phase":
        exp.update(endTime=0.00004, samplePeriod=0.000005)
        for block in blocks.values():
            block["period"] = 0.00001
        blocks["fast"]["phase"] = 0.000005
    return doc


def _reference(case: str, t: int) -> tuple[dict, dict]:
    """按整数 µs 直接求闭式解，不调用控制更新函数。终帧读取 T⁻ 的保持值。"""
    k = t // 10
    if case.startswith("A"):
        sign = -1 if case == "A-lower" else 1
        duration = 200 if case == "A-long" else 1
        error = sign if k < duration else -sign
        # 将积分、比例、偏置和上下限都按万分之一占空比计量。
        initial = 0 if case == "A-zero" else sign * 4500
        positive = min(k + 1, duration)
        reverse = k + 1 - positive
        legacy_i = initial + sign * (positive - reverse)
        target_i = legacy_i if initial == 0 else initial - sign * reverse

        def duty(integral):
            return min(9500, max(500, 5000 + 100 * error + integral)) / 10000

        return ({"neg": -sign, "err": error, "duty": duty(legacy_i)},
                {"duty": duty(target_i), "integral": target_i / 10000,
                 "frozen": initial != 0 and k < duration})
    if case.startswith("B"):
        # 保留旧图实际解析出的周期。新建图显式使用 10 µs 任务。
        first = 5 if case == "B-implicit50" else 1
        integral = max(0, k + 1 - first) / 100
        return ({"ref": 1, "delayed": int(k >= first), "integral": integral},
                {"integral": k / 100, "preserveLegacyPeriod": integral})
    phase = case == "C-phase"
    slow = int(t >= (10 if phase else 200))
    fast = int(t >= 15) if phase else slow
    return ({"value": 1, "slow": slow, "fast": fast},
            {"fast": int(t >= (15 if phase else 210)), "producerFirst": fast})


def _invoke(cli: Path, folder: Path, op: str, *args: str) -> dict:
    result = read(invoke(folder, op, cli, op, *args, cwd=folder, timeout=60))
    check(result.get("ok") is True, f"{op} 未返回成功，详见 {folder}")
    return result


def _read_frames(folder: Path, plan: dict) -> list[dict]:
    manifest = read(folder / "manifest.json")
    check(manifest["recordComplete"] and manifest["status"] == "completed"
          and manifest["D"] == manifest["S"] == plan["samples"]
          and manifest["worker"]["planDigest"] == plan["planDigest"],
          f"{folder.name} 的记录或计划不完整")
    for name in ("events.jsonl", "diagnostics.jsonl"):
        check(not (folder / name).read_bytes().strip(), f"{folder.name}/{name} 应为空")
    frames = []
    for index in sorted((folder / "waves").glob("*.index.json"),
                        key=lambda p: int(p.name.split(".")[0])):
        frames.extend(read(index.with_name(index.name.replace(".index", "")))["frames"])
    check(len(frames) == plan["samples"] and frames[0]["planDigest"] == plan["planDigest"],
          f"{folder.name} 的波形帧数或计划摘要不符")
    return frames


def _verify(case: str, folder: Path, doc: dict, plan: dict, baseline: dict) -> dict:
    exp = doc["experiment"]
    end = round(exp["endTime"] * 1e6)
    step = round(exp["samplePeriod"] * 1e6)
    times = range(0, end + 1, step)
    references = [_reference(case, min(t, end - 1)) for t in times]
    write(folder / "reference.json", [
        {"timeUs": t, "legacy": old, "target": new}
        for t, (old, new) in zip(times, references)
    ])
    check(plan["samples"] == len(times) and not plan["diagnostics"], "编译样本数或诊断与基线不符")
    frames = _read_frames(folder / "run", plan)
    replay = _read_frames(folder / "replay", plan)
    rows = []
    max_error = 0.
    first_change = None
    output = baseline["channel"]
    for i, (t, frame, repeated, (old, new)) in enumerate(zip(times, frames, replay, references)):
        check(frame == repeated, f"{t} µs 重放首差，帧 {i + 1}")
        check(frame["s"] == i + 1 and frame["microstep"] == 0 and frame["events"] == []
              and abs(frame["time"] - t / 1e6) <= 1e-15, f"{t} µs 帧序号、时刻或事件不符")
        values = frame["values"]
        actual = {key: values[f'Y["{key}"]'] for key in old}
        for key, expected in old.items():
            error = abs(actual[key] - expected)
            check(math.isfinite(error) and error <= TOL,
                  f"{t} µs 的 {key} 实测 {actual[key]}，旧版参考 {expected}")
            max_error = max(max_error, error)
        if first_change is None and abs(actual[output] - new[output]) > TOL:
            first_change = {"timeUs": t, "channel": output, "actual": actual[output],
                            "target": new[output]}
        rows.append({"timeUs": t, **actual})
    write(folder / "observed.json", rows)
    for point in baseline["points"]:
        t = point["timeUs"]
        i = times.index(t)
        check(abs(rows[i][output] - point["observed"]) <= TOL,
              f"{t} µs 的 {output} 与原始实测不一致")
        check(abs(references[i][1][output] - point["target"]) <= TOL,
              f"{t} µs 的 {output} 新版参考与冻结目标不一致")
    check(plan["planDigest"] == baseline["planDigest"], "执行计划摘要与旧版基线不同")
    return {"case": case, "status": "通过", "frames": len(rows), "maxAbsError": max_error,
            "modelDigest": plan["modelDigest"], "planDigest": plan["planDigest"],
            "firstDifferenceFromTarget": first_change, "replay": True}


def run(root: Path, cli: Path, out: Path) -> dict:
    """在独占输出目录中编译、运行、重放每个变体，保留成功或失败的原始记录。"""
    fixtures = root / "tests/control/unified/legacy"
    frozen = read(fixtures / "expected.json")
    check(frozen["absoluteTolerance"] == TOL and set(frozen["cases"]) == set(CASES),
          "冻结的用例或容差与执行清单不一致")
    write(out / "expected.json", frozen)
    results = []
    for case in CASES:
        folder = out / case
        folder.mkdir()
        try:
            doc = _input(fixtures, case)
            write(folder / "input.ddec", doc)
            plan = _invoke(cli, folder, "compile", "input.ddec", "--target", "L1", "--explain")
            actual = _invoke(cli, folder, "run", "input.ddec", "--out", "run")
            replay = _invoke(cli, folder, "replay", "run", "--out", "replay")
            check(replay["match"] and actual["planDigest"] == replay["planDigest"] == plan["planDigest"]
                  and actual["digest"] == replay["digest"] == plan["modelDigest"],
                  "运行、重放或编译的计划及模型摘要不一致")
            result = _verify(case, folder, doc, plan, frozen["cases"][case])
            result["inputSha256"] = digest(folder / "input.ddec")
            if case == "C-reversed":
                check(read(folder / "observed.json") == read(out / "C/observed.json"), "重排后控制轨迹变化")
            results.append(result)
            write(folder / "result.json", result)
        except Exception as exc:
            write(folder / "result.json", {"case": case, "status": "失败", "firstFailure": str(exc)})
            raise RuntimeError(f"UC01 {case} 失败，详见 {folder}。{exc}") from exc
    write(out / "vectors.json", results)
    return {"status": "通过", "baseline": frozen["baseline"],
            "cases": len(results), "frames": sum(r["frames"] for r in results),
            "maxAbsError": max(r["maxAbsError"] for r in results),
            "targetDifferences": [r["case"] for r in results if r["firstDifferenceFromTarget"]],
            "evidence": "vectors.json"}
