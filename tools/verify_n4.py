#!/usr/bin/env python3
"""Build and measure the headless V10 fixture; no UI or platform job scheduler."""
import argparse
import ctypes
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import tempfile

from n4_thd import analyze

ROOT = Path(__file__).resolve().parents[1]
TARGET = ROOT / "target"
EXE = ".exe" if os.name == "nt" else ""


def environment():
    info = dict(os=platform.platform(), cpu=platform.processor(), threads=1,
                rustc=subprocess.check_output(["rustc", "-V"], text=True).strip(),
                profile="release", rustflags=os.environ.get("RUSTFLAGS", ""),
                random_seed=None, recorded_signals=5, batch_workers=3)
    if os.name == "nt":
        info.update(json.loads(subprocess.check_output([
            "pwsh", "-NoProfile", "-Command",
            "@{cpu=(Get-CimInstance Win32_Processor).Name.Trim(); "
            "ram_bytes=(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory} | ConvertTo-Json"
        ])))
    return info


def measure(executable, mode, repeats, wave):
    # A separate process per mode so warmup and recorded output cannot pollute
    # another mode's peak working set. Sampling reads the OS high-water mark.
    peak = None
    with subprocess.Popen([executable, mode, str(repeats), wave], cwd=ROOT,
                          stdout=subprocess.PIPE, text=True) as child:
        if os.name == "nt":
            class Memory(ctypes.Structure):
                _fields_ = [("cb", ctypes.c_uint32), ("faults", ctypes.c_uint32),
                            ("peak", ctypes.c_size_t), ("rest", ctypes.c_size_t * 7)]

            counters = Memory()
            counters.cb = ctypes.sizeof(counters)
        while True:
            try:
                output, _ = child.communicate(timeout=0.05)
                break
            except subprocess.TimeoutExpired:
                if os.name == "nt" and ctypes.windll.psapi.GetProcessMemoryInfo(
                    ctypes.c_void_p(int(child._handle)), ctypes.byref(counters), counters.cb
                ):
                    peak = max(peak or 0, counters.peak)
        if child.returncode:
            raise RuntimeError(f"{mode} failed: {child.returncode}")
    data = json.loads(output)
    if len(data["seconds"]) != repeats or data["cycles"] != 10000:
        raise ValueError(f"incomplete {mode} benchmark")
    return data, peak


def sweep(binary, repeats, wave):
    # Interleave short blocks: a whole 20-run mode can otherwise coincide
    # with a transient clock or load change and bias the recording delta.
    modes = ["cold", "solve", "record"]
    results, times, peaks = {}, {m: [] for m in modes}, {m: [] for m in modes}
    for offset in range(0, repeats, 5):
        for mode in modes:
            data, peak = measure(binary, mode, min(5, repeats-offset), wave)
            times[mode].extend(data.pop("seconds"))
            if peak is not None:
                peaks[mode].append(peak)
            if results.setdefault(mode, data) != data:
                raise ValueError(f"{mode} diverged between blocks")
        modes.reverse()
    for mode, data in results.items():
        samples = times[mode]
        data.update(seconds=samples, median_s=statistics.median(samples),
                    p95_s=sorted(samples)[math.ceil(.95 * repeats) - 1],
                    peak_working_set_bytes=max(peaks[mode], default=None))
        print(mode, data["median_s"], data["p95_s"], data["peak_working_set_bytes"], flush=True)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repeats", type=int, default=20)
    parser.add_argument("--klu", action="store_true", help="also build and run optional SuiteSparse comparison")
    args = parser.parse_args()
    if args.repeats < 1:
        parser.error("positive --repeats required")
    subprocess.run([sys.executable, "-B", "tools/test_n4_thd.py"], check=True, cwd=ROOT)
    build = ["cargo", "build", "--release", "--locked", "--offline", "--target-dir"]
    subprocess.run([*build, TARGET, "-p", "ddea-kernel", "--example", "n4"], check=True, cwd=ROOT)
    binary = TARGET / "release" / "examples" / ("n4" + EXE)
    klu = TARGET / "n4-klu" / "release" / ("n4-klu" + EXE)
    if args.klu:
        subprocess.run([*build, TARGET / "n4-klu", "--manifest-path", "tools/n4-klu/Cargo.toml"],
                       check=True, cwd=ROOT)
    folder = Path(tempfile.mkdtemp(prefix="n4-", dir=TARGET))
    wave = folder / "steady.csv"
    report = {"environment": environment(), "scope": "fixed gates; headless kernel only",
              "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest()}
    report.update(sweep(binary, args.repeats, wave))
    if report["solve"]["result"] != report["record"]["result"]:
        raise ValueError("recording altered numerical result or event counts")
    report["thd"] = analyze(wave)
    report["wave_sha256"] = hashlib.sha256(wave.read_bytes()).hexdigest()
    report["batch"] = json.loads(subprocess.check_output([binary, "batch"], cwd=ROOT))
    report["uncached"] = json.loads(subprocess.check_output([binary, "replay"], cwd=ROOT))
    if args.klu:
        report["klu_sha256"] = hashlib.sha256(klu.read_bytes()).hexdigest()
        report["klu_runs"] = [json.loads(subprocess.check_output([klu], cwd=ROOT)) for _ in range(3)]
    path = folder / "report.json"
    path.write_text(json.dumps(report, indent=2, allow_nan=False) + "\n", encoding="utf-8")
    print(path)


if __name__ == "__main__":
    main()
