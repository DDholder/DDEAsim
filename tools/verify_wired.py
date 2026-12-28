"""复验新版电路。保留原工程、编译结果、作业与重放、性能数据及第一处差异。"""
import argparse
import ctypes
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import time

ROOT = Path(__file__).resolve().parents[1]
EXAMPLES = ROOT / "tests/app/fixtures/wired"


def read(path):
    return json.loads(path.read_bytes())


def write(path, obj):
    path.write_text(json.dumps(obj, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def frames(record):
    for item in sorted((f for f in (record / "waves").glob("*.json") if f.stem.isdigit()),
                       key=lambda f: int(f.stem)):
        yield from read(item)["frames"]


def peak(process):
    if not hasattr(ctypes, "windll"):
        return None
    class Counters(ctypes.Structure):
        _fields_ = [("size", ctypes.c_ulong), ("faults", ctypes.c_ulong),
                    ("peak", ctypes.c_size_t), ("rest", ctypes.c_size_t * 7)]
    counters = Counters()
    if ctypes.windll.psapi.GetProcessMemoryInfo(ctypes.c_void_p(int(process._handle)),
                                                ctypes.byref(counters), ctypes.sizeof(counters)):
        return counters.peak
    return None


def invoke(cli, args, path, expected=0, monitor=None):
    start = time.perf_counter()
    first = None
    with path.open("wb") as out, subprocess.Popen([cli, *args], stdout=out, stderr=subprocess.PIPE) as proc:
        while proc.poll() is None:
            if monitor and first is None and (monitor / "waves/1.json").exists():
                first = time.perf_counter() - start
            if time.perf_counter() - start > 120:
                proc.kill()
                raise RuntimeError(f"{args} 超时")
            time.sleep(0.004)
        elapsed = time.perf_counter() - start
        memory = peak(proc)
        log = proc.stderr.read().decode("utf-8", errors="replace")
        if proc.returncode != expected:
            raise RuntimeError(f"{path.name} 返回 {proc.returncode}。{log[:500]} {path.read_text('utf-8')[:600]}")
    return read(path), elapsed, memory, (first if first is not None else elapsed)


def verify_values(name, data):
    row = data[-1]["values"]
    if name == "divider":
        assert len(row) == 2 and all(abs(v - 6) < 1e-6 for v in row.values()), row
    if name == "energy":
        assert abs(row['E["load","System"]'] - 0.012) < 1e-10, row
        assert abs(row['P["input","System"]'] - 12) < 1e-9, row
    if name == "eka-buck-2phase":
        assert len(data) == 801
        switches = ['G["Q101"]', 'G["Q102"]', 'G["Q201"]', 'G["Q202"]']
        assert {tuple(f['values'][k] for k in switches) for f in data} == {(1, 0, 0, 1), (0, 1, 1, 0)}
        for sample in data:
            v = sample['values']
            assert abs(v['V["OUT","0"]'] - 12) < 0.01, v
            assert abs(v['I["L101"]'] + v['I["L201"]'] - 2) < 0.03, v
    if name == "two_cells":
        assert row['B["A","output"]'] == 6 and row['B["B","output"]'] == 12, row
    if name == "high_side_pwm":
        assert {round(f["values"]['V["g","0"]'], 8) for f in data} == {24, 39}
        assert all(abs(f["values"]['V["g","e"]'] - 15 * f["values"]['G["Q1"]']) < 1e-8 for f in data)
        assert all(abs(f["values"]['D["PWM1"]'] - 0.33) < 1e-12 and
                   abs(f["values"]['Y["PWM1"]'] - 0.333) < 1e-12 for f in data)
    if name == "gate_rc":
        first = next(e for f in data for e in f["events"] if e["source"] == "gate.Q1" and e["right"] == 1)
        assert abs(first["eventTime"] - 40.54651e-9) < 1e-9, first


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/release/ddea.exe")
    parser.add_argument("--examples", type=Path, default=EXAMPLES)
    args = parser.parse_args()
    dest = args.out.resolve()
    dest.mkdir(parents=True, exist_ok=False)
    projects = dest / "projects"
    projects.mkdir()
    for p in args.examples.glob("*.ddec"):
        shutil.copyfile(p, projects / p.name)
    base = read(projects / "closed_loop_buck.ddec")
    for name, count in [("no_scope", 0), ("single_scope", 1), ("shared_scope", 2), ("long_run", 1)]:
        variant = json.loads(json.dumps(base))
        exp = variant["experiment"]
        graph = exp["wiring"]
        kept = {f"Scope{i+1}" for i in range(count)}
        graph["components"] = [c for c in graph["components"] if c["type"] != "Scope" or c["id"] in kept]
        wires = [w for w in graph["connections"] if not w["to"]["instanceId"].startswith("Scope")]
        primary = [w for w in graph["connections"] if w["to"]["instanceId"] == "Scope1"]
        for scope in sorted(kept):
            for w in primary:
                wires.append(dict(w, id=scope+"_"+w["id"], to=dict(w["to"], instanceId=scope)))
        graph["connections"] = wires
        exp["measurementPlan"]["channels"] = ['V["out","0"]', 'I["L1"]'] if count else []
        if name == "long_run":
            exp["endTime"] *= 4
        variant.pop("view", None)
        write(projects / (name + ".ddec"), variant)
    results = []
    reference = None
    for p in sorted(projects.glob("*.ddec")):
        name = p.stem
        if name == "cell":
            continue
        folder = dest / name
        folder.mkdir()
        plan, compile_elapsed, _, _ = invoke(args.cli, ["compile", p, "--target", "L1", "--explain"], folder / "plan.json")
        output = folder / "run"
        result, elapsed, memory, first = invoke(args.cli, ["run", p, "--out", output], folder / "job.json", monitor=output)
        assert result["planDigest"] == plan["planDigest"], name
        repeated = folder / "replay"
        invoke(args.cli, ["replay", output, "--out", repeated], folder / "replay.json")
        samples = list(frames(output))
        again = list(frames(repeated))
        assert len(samples) == len(again) == result["D"] == result["S"], name
        for a, b in zip(samples, again):
            if a != b:
                write(folder / "first-difference.json", [a, b])
                raise AssertionError(f"{name} 在第 {a['s']} 帧重放不一致。")
        verify_values(name, samples)
        events = [e for frame in samples for e in frame["events"]]
        if name in ("no_scope", "single_scope", "shared_scope", "closed_loop_buck"):
            if reference is None:
                reference = events
            assert reference == events, f"{name} 改变了开关事件序列。"
        results.append(dict(name=name, frames=len(samples), channels=len(result["channels"]), events=len(events),
                            eventDigest=hashlib.sha256(json.dumps(events, sort_keys=True).encode()).hexdigest(),
                            compileMs=round(compile_elapsed * 1000, 2), runMs=round(elapsed * 1000, 2),
                            firstBlockMs=round(first * 1000, 2), cliPeakBytes=memory,
                            recordBytes=sum(f.stat().st_size for f in output.rglob("*") if f.is_file())))
        print(name, len(samples), "帧，重放一致", flush=True)
        write(dest / "results.json", results)
    # 用同一接线改变记录间隔。只比较相同物理时刻，开关事件按来源、顺序、动作和时间核对。
    coarse = json.loads(json.dumps(base))
    coarse["experiment"]["samplePeriod"] *= 5
    write(dest / "coarse.ddec", coarse)
    invoke(args.cli, ["run", dest / "coarse.ddec", "--out", dest / "coarse"], dest / "coarse-run.json")
    fine = list(frames(dest / "closed_loop_buck/run"))
    sparse = list(frames(dest / "coarse"))
    paired = list(zip(fine[::5], sparse, strict=True))
    assert all(abs(a["time"] - b["time"]) < 1e-14 for a, b in paired)
    max_diff = {k: max(abs(a["values"][k] - b["values"][k]) for a, b in paired) for k in fine[0]["values"]}
    a_events, b_events = ([e for f in rows for e in f["events"]] for rows in (fine, sparse))
    events = list(zip(a_events, b_events, strict=True))
    ordered = all(a["source"] == b["source"] and (a["right"] > a["left"]) == (b["right"] > b["left"]) for a, b in events)
    time_error = max(abs(a["eventTime"] - b["eventTime"]) for a, b in events)
    write(dest / "compare-grids.json", dict(samples=len(paired), events=len(events), sameOrder=ordered,
                                            maxTimeError=time_error, maxDiff=max_diff))
    assert ordered and time_error < 1e-10 and max(max_diff.values()) < 1e-6, max_diff
    old = ROOT / "tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec"
    before = old.read_bytes()
    rejected, *_ = invoke(args.cli, ["validate", old], dest / "rejected.json", expected=2)
    assert rejected["diagnostics"][0]["code"] == "circuit.wiring_version" and old.read_bytes() == before
    for tag, pin, expected in (("feedback", "w6", "Error.in2"), ("actuator", "w8", "PWM1.in"),
                              ("record", "w9", "示波器"), ("polarity", "w3", "VGE.p")):
        broken = json.loads(json.dumps(base))
        connections = broken["experiment"]["wiring"]["connections"]
        connections.remove(next(w for w in connections if w["id"] == pin))
        path = dest / (tag + ".ddec")
        write(path, broken)
        out = dest / ("invalid-" + tag)
        for command in (["validate", path], ["compile", path, "--target", "L1"], ["run", path, "--out", out]):
            rejected, *_ = invoke(args.cli, command, dest / (tag + "-" + command[0] + ".json"), expected=2)
            error = rejected["diagnostics"][0]
            assert error["code"] == "circuit.wiring_mismatch" and expected in error["message"], error
            assert not out.exists(), f"{tag} 错误生成了运行数据。"
    print(json.dumps(dict(ok=True, cases=len(results))))


if __name__ == "__main__":
    main()
