"""用冻结 B 包的工作台、工作进程和 CLI 复验独立控制图。"""
import argparse
import cmath
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BASE = ROOT / "target/acceptance/control-U9-candidate-267031631/packages"
APP = BASE / "DDEAsim-win-x64"
ZIP_HASH = "84f2a06f6deb2f53463fce0d123bc7e4dbbb44f62c0b75a5c530ea53a4e0eb1b"


def save(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")


def read(path):
    return json.loads(path.read_bytes())


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check(folder, when, app, expected_sha):
    def digest(path):
        return hashlib.sha256(path.read_bytes()).hexdigest()

    expected = read(app.parent / "freeze.json")
    archive = digest(app.with_suffix(".zip"))
    files = {f.relative_to(app).as_posix(): digest(f) for f in app.rglob("*") if f.is_file()}
    require(archive == expected_sha == expected["sha256"] and files == expected["files"], "冻结包与清单不符")
    save(folder / (when + ".json"), {"sha256": archive, "文件数": len(files), "软件包": str(app)})


def desktop(folder, app, scene, stage, entry, parts=None):
    import webview2_g2 as host

    def archive():
        # 未保存作业由宿主在退出时清理。仅复制本轮进程在专属临时目录生成的完整记录。
        candidates = list(folder.parent.glob("ddea_unsaved_*/.ddea_runs/*/manifest.json"))
        require(len(candidates) == 1, "未保存作业记录须唯一")
        shutil.copytree(candidates[0].parent, folder / "original")
        return {"ok": True}

    base = (ROOT / "tests/topology/blind/driver.js").read_text(encoding="utf-8")
    code = (HERE / "actions.js").read_text(encoding="utf-8")
    actions = f"const scene = '{scene}', stage = '{stage}', parts = {json.dumps(parts)};\n" + code
    marker = "/* 执行盲测动作 */"
    require(marker in base, "缺少冒烟驱动插入点")
    path = folder / (stage + ".js")
    path.write_text(base.replace(marker, actions), encoding="utf-8")
    try:
        result, _ = host.exercise(entry, ui_dir=app / "ui", driver=path,
                                  measurement=("archive", archive, lambda _proc: None) if stage == "build" else None)
    finally:
        if (folder / "smoke.json").exists():
            shutil.copyfile(folder / "smoke.json", folder / (stage + "-smoke.json"))
    save(folder / (stage + ".json"), result)
    require(not result.get("failure"), result.get("failure"))
    return result


def cli(folder, name, *args):
    from webview2_g2 import CLI
    proc = subprocess.run([CLI, *args], capture_output=True, timeout=75)
    (folder / (name + ".json")).write_bytes(proc.stdout)
    (folder / (name + ".err")).write_bytes(proc.stderr)
    require(proc.returncode == 0, name + " 命令执行失败")
    return json.loads(proc.stdout)


def replay(folder, label, run, gui):
    from webview2_g2 import recorded_frames

    manifest = read(run / "manifest.json")
    frames = list(recorded_frames(run))
    require(manifest["engine"] == "control-unified/1" and manifest["executor"] == "worker"
            and manifest["recordComplete"] and manifest["simulated"], label + " 无完整原生记录")
    states = [s for s in gui["statuses"] if s["status"] in ("paused", "completed")]
    require([(s["status"], s["D"], s["S"]) for s in states] == [
        ("paused", 2, 2), ("paused", 3, 3), ("completed", 7, 7)
    ], label + " 断点与单步顺序错误")
    require(len({s["frozenRevision"] for s in states}) == 1 and
            {s["runId"] for s in states} == {manifest["runId"]}, label + " 运行身份或冻结修订改变")
    require(len(frames) == 7 and not frames[-1]["events"] and frames[-1]["values"] == frames[-2]["values"],
            label + " 终点应只记录保持值")
    for j, frame in enumerate(frames):
        require(frame["s"] == j + 1 and frame["time"] == j / 100000, f"{label} 帧 {j} 时间不符")
        if j < 6:
            require(len(frame["events"]) == 6 and all(
                e["sequence"] == j and e["tick"] == j * 10000000 and e["eventTime"] == frame["time"]
                and e["right"] == frame["values"][e["source"]] for e in frame["events"]
            ), f"{label} 第 {j} 拍事件不符")
    for state in states:
        n = state["D"]
        prefix = next(p for p in gui["prefixes"] if p["verifiedPrefixD"] == n and p["runId"] == manifest["runId"])
        require(prefix["engine"] == manifest["engine"] and prefix["isComplete"] == (n == 7)
                and prefix["status"] == state["status"], f"{label} 前缀 {n} 状态不符")
        events = [e for frame in frames[:n] for e in frame["events"]]
        for i, (row, event) in enumerate(zip(prefix["events"], events, strict=True)):
            expected = {k: event[k] for k in ("clockId", "inputs", "left", "right", "state", "microstep", "tick", "sequence")}
            require(row["source"] == event["source"] and row["time"] == event["eventTime"]
                    and row["stateChanges"] == expected, f"{label} 前缀 {n} 的第 {i} 个事件不符")
    name = label + "-replay"
    result = cli(folder, name, "replay", run, "--out", folder / name)
    require(result["match"] and result["simulated"] and result["planDigest"] == manifest["worker"]["planDigest"]
            and list(recorded_frames(folder / name)) == frames, label + " CLI 帧或事件重放不符")
    return frames


def local_trace(frames, parts, gain):
    previous = -0.375
    trace = []
    for j, frame in enumerate(frames[:-1]):
        step = 0.25 if j < 2 else 1.25
        total = 2 * step - 0.5 * 0.5
        current = gain * total
        limited = min(0.75, max(0, previous))
        outputs = dict(step=step, value=0.5, sum=total, gain=current, delay=previous, limit=limited)
        inputs = {"step": {}, "value": {}, "sum": {"in1": step, "in2": 0.5},
                  "gain": {"in": total}, "delay": {"in": current}, "limit": {"in": previous}}
        events = {e["source"]: e for e in frame["events"]}
        for name, expected in outputs.items():
            e = events[parts[name] + ".out"]
            require(e["right"] == expected and e["inputs"] == inputs[name],
                    f"增益 {gain} 第 {j} 拍 {name} 输入或输出不符，期望 {expected}，实测 {e}")
        require(events[parts["delay"] + ".out"]["state"]["stored"] == current, f"第 {j} 拍延时状态错误")
        previous = current
        trace.append(limited)
    return trace


def loop_trace(frames, parts):
    # 独立以两个一阶惯性环节的物理输出为状态，解析推进保持输入。
    x = y = outer_i = inner_i = lowpass = worst = 0.
    a = math.exp(-0.01)
    for j, frame in enumerate(frames[:-1]):
        outer = 0.7 - y
        pi = 0.5 + 0.27 * outer + outer_i
        inner = pi - y
        derivative = 0.000012 * 4300 * (inner - lowpass)
        pid = 0.5 + 0.18 * inner + inner_i + derivative
        outer_i += 35e-5 * outer
        inner_i += 150e-5 * inner
        lowpass += (1 - math.exp(-0.043)) * (inner - lowpass)
        events = {e["source"]: e for e in frame["events"]}
        expected = dict(ref=0.7, outer=outer, pi=pi, inner=inner, pid=pid, plant=y)
        errors = [abs(events[parts[k] + ".out"]["right"] - value) for k, value in expected.items()]
        state = events[parts["pid"] + ".out"]["state"]
        errors.extend([abs(state["filter"] - lowpass), abs(state["derivative"] - derivative),
                       abs(state["integral"] - inner_i), abs(events[parts["pi"] + ".out"]["state"]["integral"] - outer_i)])
        require(all(error < 1e-12 for error in errors), f"双环第 {j} 拍超限，偏差为 {errors}")
        worst = max(worst, *errors)
        x, y = pid + (x - pid)*a, pid + (y - pid + 0.01*(x - pid))*a
    return worst


def curves(folder, parts, result):
    require(len(result["requests"]) == len(result["analyses"]) == 2, "多环应产生两次独立分析")
    report = {}
    for pos, (tag, controller) in enumerate([("outer", "pi"), ("inner", "pid")]):
        req, gui = result["requests"][pos], result["analyses"][pos]
        selection = dict(plantId=parts["plant"], controllerId=parts[controller],
                         injectionId=parts[tag], returnId=parts["plant"])
        require(req["loopSelection"] == gui["loopSelection"] == selection and gui["ok"]
                and req["requestId"] == gui["requestId"], tag + " 断环身份错误")
        require(set(gui["pathIds"]) == {parts[key] for key in ("inner", "outer", "plant", "pi", "pid")},
                tag + " 断环丢失反馈路径")
        path = folder / (tag + "-request.json")
        save(path, req)
        replayed = cli(folder, tag, "tune", path)
        require(replayed["parameterVersion"] == gui["parameterVersion"]
                and replayed["responses"] == gui["responses"], tag + " CLI 频响与工作台不符")
        reordered = folder / (tag + "-reverse.json")
        save(reordered, dict(req, blocks=req["blocks"][::-1], edges=req["edges"][::-1]))
        require(cli(folder, tag + "-reversed", "tune", reordered) == replayed, tag + " 重排改变结果")
        count = invalid = 0
        max_db = max_deg = 0.
        require(len(req["omegaRadS"]) == 121 and req["ts"] == 1e-5, "分析网格或周期错误")
        for domain in ("continuous", "discrete"):
            for i, w in enumerate(req["omegaRadS"]):
                s = w * 1j
                if domain == "continuous":
                    plant = (1 + 0.001*s)**-2
                    pi = 0.27 + 35/s
                    pid = 0.18 + 150/s + 0.000012 * 4300 * s / (s + 4300)
                else:
                    z = cmath.exp(1e-5*s)
                    a = math.exp(-0.01)
                    plant = ((1 - 1.01*a)*z + a*a - 0.99*a) / (z-a)**2
                    pi = 0.27 + 35e-5 / (z-1)
                    pid = 0.18 + 150e-5 / (z-1) + 0.000012 * 4300 * (z-1)/(z-math.exp(-0.043))
                g = plant * pid
                loop = pi*g/(1+g) if tag == "outer" else g/(1+pi*g)
                for key, expected in {"plant": plant, "returnRatio": loop, "closedLoop": loop/(1+loop)}.items():
                    point = gui["responses"][key][domain]["points"][i]
                    where = f"{tag} {domain} {key} {w} rad/s"
                    if domain == "discrete" and w >= math.pi / 1e-5:
                        require(not point["valid"] and point["reason"] == "above_nyquist", where + " 误用超频点")
                        invalid += 1
                        continue
                    require(point["valid"] and point["omegaRadS"] == w, where + " 频点无效")
                    db = abs(20*math.log10(abs(expected)) - point["gainDb"])
                    deg = abs(math.remainder(math.degrees(cmath.phase(expected)) - point["phaseDeg"], 360))
                    require(db < 0.01 and deg < 0.1, f"{where} 误差 {db} dB、{deg}° 超限")
                    max_db, max_deg = max(max_db, db), max(max_deg, deg)
                    count += 1
        report[tag] = {"有效点": count, "越界点": invalid, "最大幅值误差dB": max_db,
                       "最大相位误差度": max_deg, "参数版本": gui["parameterVersion"]}
    require(report["outer"]["参数版本"] != report["inner"]["参数版本"], "切口改变后复用旧版本")
    return report


def compare(folder, scene, first, second):
    from webview2_g2 import recorded_frames

    parts = first["parts"]
    original = folder / "original"
    reopened = Path(second["outDir"])
    require(reopened.parent.samefile(folder / ".ddea_runs"), "重开作业目录不在本轮工程下")
    model = read(folder / "model.ddea")
    snapshot = read(reopened / "snapshot/input.json")["model"]
    for key in ("projectId", "clocks", "components", "controlLinks", "experiment"):
        require(snapshot[key] == model[key], "重开时字段不一致 " + key)
    old = replay(folder, "original", original, first)
    new = replay(folder, "saved", reopened, second)
    cli(folder, "run", "run", folder / "model.ddea", "--out", folder / "run")
    require(list(recorded_frames(folder / "run")) == new, "CLI 从保存的工程运行和桌面不一致")
    summary = {"用例": scene, "帧数": len(new), "事件数": sum(len(f["events"]) for f in new),
               "初版计划": old[0]["planDigest"], "重开计划": new[0]["planDigest"]}
    if scene == "uc09":
        require(old[0]["planDigest"] != new[0]["planDigest"], "增益修改后计划未更新")
        summary["增益0.5的限幅输出"] = local_trace(old, parts, 0.5)
        summary["增益0.25的限幅输出"] = local_trace(new, parts, 0.25)
    else:
        require(old == new, "双环保存重开后原生帧有差异")
        summary["双环时域最大偏差"] = loop_trace(new, parts)
        summary["断环"] = curves(folder, parts, second)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scene", choices=["uc09", "uc13"])
    parser.add_argument("--package", type=Path, default=APP, help="同结构的解压目录，旁边须有同名 ZIP 和 freeze.json")
    parser.add_argument("--sha256", default=ZIP_HASH, help="预期的 ZIP SHA-256")
    args = parser.parse_args()
    scene, app = args.scene, args.package.resolve()
    out = ROOT / "target/acceptance/control-standalone"
    out.mkdir(parents=True, exist_ok=True)
    folder = Path(tempfile.mkdtemp(dir=out, prefix=scene + "-")) / "experiment"
    folder.mkdir()
    print(folder, flush=True)
    check(folder, "测前", app, args.sha256.lower())
    try:
        os.environ.update(DDEA_DESKTOP_HOST=str(app / "DDEAsim.exe"), DDEA_SMOKE_SAVE_CONTROL="model.ddea",
                          TEMP=str(folder.parent), TMP=str(folder.parent))
        sys.path.insert(0, str(ROOT / "crates/desktop/tests"))
        os.chdir(folder)
        seed = folder / "seed.ddec"
        save(seed, {"schemaVersion": "1.0", "interfaceVersion": "1.0", "kind": "circuit",
                    "projectId": "seed", "ports": [], "components": [], "connections": [], "instances": []})
        first = desktop(folder, app, scene, "build", seed)
        model = folder / "model.ddea"
        before = model.read_bytes()
        second = desktop(folder, app, scene, "reopen", model, first["parts"])
        require(model.read_bytes() == before, "重开后工程意外改变")
        result = compare(folder, scene, first, second)
    except Exception as exc:
        save(folder / "首差.json", {"错误": str(exc)})
        raise
    finally:
        check(folder, "测后", app, args.sha256.lower())
    save(folder / "报告.json", result)
    print(json.dumps(result, ensure_ascii=False), flush=True)


if __name__ == "__main__":
    main()
