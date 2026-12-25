"""在 Windows x64 上独立启动 release CLI，测量 PCB-V15 参考工况和取消。"""

import ctypes as ct
import hashlib
import json
import os
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
INPUT = ROOT / "tests/pcb/studies/t01.json"
STRIP = ROOT / "tests/pcb/analytical/strip_50mm.json"
BINARY = ROOT / "target/release/ddea.exe"
LIMITS = {"medianSeconds": 60, "peakBytes": 2**31, "cancelSeconds": 5,
          "analyticRelative": 0.01, "residual": 1e-8, "currentError": 1e-6, "powerError": 1e-4}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def machine():
    import winreg
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as cpu:
        model = winreg.QueryValueEx(cpu, "ProcessorNameString")[0].strip()
    # MEMORYSTATUSEX 的头两个 DWORD 后跟七个 DWORDLONG。
    memory = (ct.c_uint64 * 8)()
    memory[0] = ct.sizeof(memory)
    require(ct.windll.kernel32.GlobalMemoryStatusEx(ct.byref(memory)), "无法获取物理内存")
    return {"os": platform.platform(), "architecture": platform.machine(), "cpu": model,
            "logicalProcessors": os.cpu_count(), "physicalBytes": memory[1], "solverThreads": 1}


def peak_bytes(pid, process):
    # 先取得本次子进程句柄，进程结束后再查完整生命周期的峰值工作集。
    kernel = ct.windll.kernel32
    kernel.OpenProcess.restype = ct.c_void_p
    handle = ct.c_void_p(kernel.OpenProcess(0x410, False, pid))
    require(handle.value, "无法读取验收进程内存信息")
    try:
        require(process.wait() == 0, "直流求解失败，请核对该次运行的标准输出")
        # PROCESS_MEMORY_COUNTERS 前两个 DWORD 后依次为峰值工作集等八个 SIZE_T。
        counters = (ct.c_uint64 * 9)()
        counters[0] = ct.sizeof(counters)
        ok = ct.windll.psapi.GetProcessMemoryInfo(handle, ct.byref(counters), ct.sizeof(counters))
        require(ok and counters[1] > 0, "无法读取验收进程峰值工作集")
        return counters[1]
    finally:
        kernel.CloseHandle(handle)


def sample(folder, name, cancel=False):
    cmd = ["ddea.exe", "pcb", "run", "study.json", "--out", name, "--progress"]
    marker = folder / "cancel.flag"
    if cancel:
        cmd += ["--cancel-file", marker.name]
    output = folder / f"{name}.json"
    events, started, peak = [], None, None
    with output.open("xb") as f, subprocess.Popen(
        cmd, executable=str(folder / "ddea.exe"), cwd=folder, stdout=f, stderr=subprocess.PIPE
    ) as process:
        for line in process.stderr:
            event = json.loads(line)
            events.append(event)
            if event["stage"] == "solve":
                if cancel:
                    started = time.perf_counter()
                    marker.touch(exist_ok=False)
                else:
                    peak = peak_bytes(process.pid, process)
        exit_code = process.wait()
        stopped = time.perf_counter()
    (folder / f"{name}.events.json").write_text(json.dumps(events, indent=2), encoding="utf-8")
    reply = json.loads(output.read_bytes())
    if cancel:
        require(started is not None and exit_code == 130 and not reply["ok"], "未收到取消回报")
        require(reply["diagnostics"][0]["code"] == "pcb.cancelled" and events[-1]["stage"] == "cancelled"
                and not (folder / name / "manifest.json").exists(), "取消后产生了可发布记录或未给出诊断")
        return stopped - started
    require(exit_code == 0 and reply["ok"] and peak is not None, f"{name} 执行失败")
    require([e["stage"] for e in events] == ["prepare", "mesh", "solve", "write", "completed"],
            "作业进度或终态不正确")
    elapsed = (events[-1]["elapsedUs"] - events[2]["elapsedUs"]) / 1e6
    record = reply["record"]
    level = record["paths"][0]["levels"][0]
    require(level["stats"]["triangles"] == 200000 and level["stats"]["nodes"] == 101101, "网格与 V15 不同")
    s = level["solution"]
    resistance = 1.72e-8 * 0.05 / (0.005 * 35e-6)
    references = [resistance, resistance * 10, resistance * 100, 10 / (0.005 * 35e-6)]
    actual = [s["resistanceOhm"], s["voltageDropV"], s["copperLossW"], level["sectionApm2"][0]]
    analytic = max(abs(v / expected - 1) for v, expected in zip(actual, references))
    verify = subprocess.run([folder / "ddea.exe", "pcb", "verify", name], cwd=folder,
                            stdout=subprocess.PIPE, check=False)
    require(verify.returncode == 0 and json.loads(verify.stdout)["record"] == record, "重开记录不一致")
    return {"runId": record["runId"], "inputDigest": record["inputDigest"],
            "seconds": elapsed, "peakBytes": max(peak, record["peakWorkingSetBytes"]),
            "resistanceOhm": actual[0], "voltageDropV": actual[1], "copperLossW": actual[2],
            "sectionApm2": actual[3], "analyticRelative": analytic,
            **{k: s[k] for k in ("residual", "currentError", "powerError", "iterations")}}


def main():
    require(sys.platform == "win32" and platform.machine() == "AMD64" and ct.sizeof(ct.c_void_p) == 8,
            "V15 要求 Windows x64 和 64 位 Python")
    require(BINARY.is_file(), "请先构建 release 版 ddea")
    folder = Path(tempfile.mkdtemp(prefix="pcb-v15-", dir=ROOT / "target"))
    print(f"本轮证据目录为 {folder}", flush=True)
    shutil.copyfile(BINARY, folder / "ddea.exe")
    shutil.copyfile(STRIP, folder / "strip.json")
    study = json.loads(INPUT.read_bytes())
    study["boardPath"] = "strip.json"
    study["mesh"].update(edgeM=5e-5, levels=1, maxTriangles=200000)
    (folder / "study.json").write_text(json.dumps(study, ensure_ascii=False, indent=2), encoding="utf-8")
    summary = {"case": "PCB-V15", "machine": machine(), "limits": LIMITS, "nx": 1000, "ny": 100,
               "binarySha256": hashlib.sha256((folder / "ddea.exe").read_bytes()).hexdigest(),
               "boardSha256": study["boardSha256"], "mesh": study["mesh"]}
    summary["warmup"] = sample(folder, "warmup")
    results = [sample(folder, f"run{i}") for i in range(1, 4)]
    median = statistics.median(x["seconds"] for x in results)
    delay = sample(folder, "cancelled", cancel=True)
    ok = (median <= LIMITS["medianSeconds"] and delay <= LIMITS["cancelSeconds"]
          and all(row[k] <= LIMITS[k] for row in results for k in (
              "peakBytes", "analyticRelative", "residual", "currentError", "powerError"))
          and all(row["inputDigest"] == summary["warmup"]["inputDigest"] for row in results))
    summary.update(runs=results, medianSeconds=median, cancelSeconds=delay, passed=ok)
    (folder / "v15.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2, allow_nan=False) + "\n",
                                      encoding="utf-8", newline="\n")
    print(f"三次中位耗时 {median:.6f} s，峰值工作集最大 {max(x['peakBytes'] for x in results)} B，"
          f"取消 {delay:.6f} s。")
    require(ok, "未满足 PCB-V15 门限，请检查 v15.json")


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, TypeError, ValueError) as exc:
        sys.exit(f"PCB-V15 验收失败，详情为 {exc}")
