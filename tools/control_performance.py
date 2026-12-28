"""U9 性能原始样本。每次新进程，不复用已完成记录。"""
import csv
import math
import os
import platform
import statistics
import subprocess
import time
from pathlib import Path

from control_evidence import ROOT, check, digest, read, write
from control_baseline_perf import _execute, _fixtures
from topology_scale import peak
from verify_rust import frames

SOURCES = ROOT / "tests/control/unified/study"


def system():
    cpu = platform.processor()
    memory = None
    if os.name == "nt":
        import ctypes
        import winreg
        try:
            with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
                cpu = winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
        except OSError:
            pass
        class Memory(ctypes.Structure):
            _fields_ = [("size", ctypes.c_uint32), ("load", ctypes.c_uint32),
                        ("total", ctypes.c_uint64), ("other", ctypes.c_uint64*6)]
        status = Memory()
        status.size = ctypes.sizeof(status)
        if ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status)):
            memory = status.total
    return dict(os=platform.platform(), cpu=cpu, physicalMemoryBytes=memory, logicalCpus=os.cpu_count(), threadsPerRun=1,
                seed=0, hz=50000, periods=10000, channels=17, build="release",
                memoryDefinition="峰值工作集，命令行与桌面宿主分列，未合计浏览器子进程")


def sample(cli, path, mode, start):
    path.mkdir()
    project = SOURCES / f"pfc-{start}-160.json"
    args = [cli, "study", project, "--profile"]
    record = path / "record"
    if mode != "solve":
        args.extend(["--out", record])
    data, wall, memory = _execute(ROOT, path, "run", *args)
    s = data["summary"]
    t = data["timing"]
    check(data["ok"] and data["frames"] == s["periods"] == 10000 and
          s["duration_ns"] == 200_000_000 and s["design"] == read(project)["config"] and
          t["recording"] == (mode != "solve"), "性能样本窗口或档位不符")
    size = 0
    if mode == "solve":
        check(not record.exists() and not t["rowExportMs"] and not t["recordMs"], "无输出档意外落盘")
    else:
        manifest = read(record / "manifest.json")
        check(manifest["D"] == manifest["S"] == 10000 and manifest["recordComplete"]
              and manifest["runId"] == data["runId"] and manifest["summary"] == s, "记录与计量值不一致")
        size = sum(f.stat().st_size for f in record.iterdir() if f.is_file())
    result = dict(case=data["caseId"], mode=mode, start=start, runId=data.get("runId"),
                  framesSha256=data.get("framesSha256"), work=path.name,
                  peakWorkingSetBytes=memory, outputBytes=size, cliMs=wall*1000,
                  solver=s["solver"], warmupNs=s["warmup_ns"], meanBusV=s["mean_bus_v"],
                  thdPercent=s["thd"]["ratio"]*100 if s["thd"] else None,
                  record=str(record) if mode != "solve" else None, **t)
    write(path / "sample.json", result)
    return result


def stats(values):
    return {"median": statistics.median(values), "p95": sorted(values)[math.ceil(.95*len(values))-1]}


def summarize(rows):
    return {key: stats([r[key] for r in rows]) for key in rows[0]
            if type(rows[0][key]) in (int, float)}


def paired(previous, cli, folder):
    """在完全相同的 U0 短窗上交替比较新旧程序。保留旧分派，不能由此推断新图加速比。"""
    folder.mkdir()
    result = {}
    for case in ("V06", "C"):
        work = folder / case
        work.mkdir()
        _fixtures(ROOT, case, work / "input")
        source = work / "input/model.ddec"
        expected = None
        rows = []
        for i in range(6):
            programs = [("previous", previous), ("candidate", cli)]
            for label, exe in (programs if i % 2 == 0 else reversed(programs)):
                dest = work / f"{label}-{i}"
                dest.mkdir()
                path = dest / "record"
                response, elapsed, memory = _execute(ROOT, dest, "run", exe, "run", source, "--out", path)
                raw = list(frames(path))
                manifest = read(path / "manifest.json")
                check(response["ok"] and manifest["recordComplete"] and
                      manifest["D"] == manifest["S"] == len(raw) == 101, f"{case} 短窗记录不完整")
                if expected is None:
                    expected = raw
                check(raw == expected, f"{case} 新旧程序的样本或事件不同")
                rows.append(dict(binary=label, warmup=i == 0, iteration=i, timeMs=elapsed*1000,
                                 peakBytes=memory, bytes=sum(p.stat().st_size for p in path.rglob("*") if p.is_file()),
                                 inputSha256=digest(source), runId=manifest["runId"]))
        write(work / "samples.json", rows)
        result[case] = {name: summarize([r for r in rows if r["binary"] == name and not r["warmup"]])
                        for name in ("previous", "candidate")}
    write(folder / "summary.json", result)
    return result


def check_samples(folder, rows, baseline, count):
    groups = {}
    for mode in sorted({r["mode"] for r in rows}):
        for start in ("cold", "warm"):
            items = [r for r in rows if r["mode"] == mode and r["start"] == start]
            check(len(items) == count, "分档样本数不足")
            reference = read(baseline / f"pfc-{start}-160/record/manifest.json")
            for item in items:
                current = read(folder / item["work"] / "run.json")
                check(current["summary"] == reference["summary"], "求解指标与原 U7 不同")
                if mode != "solve":
                    path = folder / item["work"] / "record/frames.jsonl"
                    check(item["framesSha256"] == reference["framesSha256"] == digest(path),
                          "逐帧实际记录与 U7 不同")
                if mode == "ui":
                    check(item["drawnTracks"] == 17 and item["displayedFrames"] == 10000
                          and item["displayedRun"] == item["runId"], "未绘制本轮完整记录")
            groups[f"{mode}-{start}"] = dict(samples=count, measurements=summarize(items), solver=items[0]["solver"])
    return groups


def export_csv(work):
    """导出六组原始值。使用实际测量值，不把缺少记录或显示的档位补成零。"""
    data = [read(work / name / "performance.json") for name in ("samples", "ui-samples")]
    check(data[0]["cliSha256"] == data[1]["cliSha256"] and data[0]["system"] == data[1]["system"],
          "命令行和桌面测量没有使用相同程序及设备")
    cases = {"solve": "无输出", "record": "完整记录", "ui": "工作台"}
    fields = {
        "work": "样本", "preparationMs": "准备与预热（ms）", "windowMs": "计时窗口（ms）",
        "firstStepMs": "首步（ms）", "controlMs": "控制（ms）", "integrationAndRootsMs": "积分与寻根（ms）",
        "metricsMs": "指标（ms）", "rowExportMs": "逐行导出（ms）", "recordMs": "写入记录（ms）",
        "publishMs": "发布记录（ms）", "cliMs": "命令行墙钟（ms）", "displayMs": "读取和绘制（ms）",
        "totalMs": "工作台全程（ms）", "peakWorkingSetBytes": "命令行峰值（B）",
        "hostPeakWorkingSetBytes": "桌面宿主峰值（B）", "outputBytes": "输出（B）",
        "displayedFrames": "显示帧数", "drawnTracks": "绘制通道数", "accepted": "接受步",
        "rejected": "拒绝步", "roots": "根", "zero_crossings": "过零", "commutations": "换流",
        "factorizations": "LU 分解", "max_step_ns": "最大步长（ns）",
        "warmupNs": "预热仿真时间（ns）", "meanBusV": "母线均值（V）", "thdPercent": "THD（%）",
        "runId": "记录标识", "framesSha256": "原始帧 SHA-256",
    }
    rows = data[0]["rows"] + data[1]["rows"]
    check(len(rows) == len({r["work"] for r in rows}) == 120, "原始样本不全或重名")
    output = work / "performance.csv"
    with output.open("x", newline="", encoding="utf-8-sig") as stream:
        writer = csv.writer(stream)
        writer.writerow(["档位", "启动状态", *fields.values()])
        for row in rows:
            item = {**row, **row["solver"]}
            writer.writerow([cases[row["mode"]], "冷启动" if row["start"] == "cold" else "暖态",
                             *(item.get(key) for key in fields)])
    return digest(output)


def nonvisual(cli, folder, count, baseline):
    folder.mkdir()
    before = digest(cli)
    rows = []
    for i in range(count):
        for start in ("cold", "warm"):
            for mode in ("solve", "record"):
                rows.append(sample(cli, folder / f"{start}-{mode}-{i:02}", mode, start))
        if i % 5 == 4:
            print(f"冷、暖态无输出与完整记录各完成 {i + 1} 次", flush=True)
    groups = check_samples(folder, rows, baseline, count)
    check(digest(cli) == before, "性能测试期间命令行程序发生变化")
    result = dict(system=system(), cliSha256=before, groups=groups, rows=rows)
    write(folder / "performance.json", result)
    return groups


def cancellation(cli, folder):
    folder.mkdir()
    record = folder / "record"
    args = [cli, "study", SOURCES / "pfc-warm-160.json", "--out", record]
    with subprocess.Popen(args, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        deadline = time.monotonic()+20
        while not (record / "frames.jsonl").exists() and proc.poll() is None and time.monotonic() < deadline:
            time.sleep(.001)
        (record / "CANCEL").touch(exist_ok=False)
        out, err = proc.communicate(timeout=30)
        evidence = dict(command=[str(a) for a in args], exit=proc.returncode, peak=peak(proc))
    (folder / "stdout.json").write_bytes(out)
    (folder / "stderr.log").write_bytes(err)
    write(folder / "command.json", evidence)
    m = read(record / "manifest.json")
    check(proc.returncode == 6 and m["status"] == "cancelled" and 0 <= m["D"] <= m["S"] < 10000 and
          not m["recordComplete"] and not read(folder / "stdout.json")["ok"], "取消被误报完整")
    return m
