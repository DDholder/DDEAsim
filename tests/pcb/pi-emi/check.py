"""对独立 RLC 网络、公开一端口和同步双线信号逐项复算。仅依赖标准库与本地 CLI。"""
import argparse
import bisect
import hashlib
import json
import math
from pathlib import Path
import statistics
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SOURCE = "7ff73693b9b1fd9d0c3b80bd88fc929a61300420cfe4525ab1e4efc1399d38d8"
TAU = math.tau


def check(condition, message):
    if not condition:
        raise ValueError(message)


def load_s1p():
    raw = (HERE / "L4RI.S1P").read_bytes()
    check(hashlib.sha256(raw).hexdigest() == SOURCE, "L4RI.S1P 原件已变更")
    lines = [s.strip() for s in raw.decode("ascii").splitlines() if s.strip() and not s.startswith("!")]
    check(lines[0] == "# Hz S RI R 50", "频率单位、表示法或参考阻抗有变")
    table = []
    for row in lines[1:]:
        f, real, imag = map(float, row.split())
        g = complex(real, imag)
        check((not table or table[-1][0] < f) and abs(1-g) > 1e-8, "频率顺序错误或开路奇点")
        table.append((f, 50*(1+g)/(1-g)))
    check(len(table) == 801, "原始采样长度不符")
    # 按原始 0 起始点序号隔行留出。不得在截取后重新编号。
    split = [[(f, v) for i, (f, v) in enumerate(table) if i % 2 == part and 1e6 <= f <= 1e7]
             for part in (0, 1)]
    check([len(s) for s in split] == [98, 98], "训练点与留出点数量不符")
    return split


def pdn(label, parts, density, span):
    source = "L4RI.S1P 训练点中位数" if label == "L4" else "独立解析试片"
    return {"kind": "pdn", "settings": {
        "schemaVersion": 1, "rail": label, "referencePlane": "独立试片单端口",
        "loopState": "无源网络", "temperatureC": 20, "temperatureRangeC": [20, 20],
        "modelFrequencyHz": span, "pointsPerDecade": density,
        "ports": [{"name": "试片", "nodes": [1, 0], "pads": ["夹具正端", "夹具回流"]}],
        "branches": [{"name": f"支路{i+1}", "nodes": [1, 0], "resistanceOhm": r,
                      "inductanceH": l, "capacitanceF": c, "source": source}
                     for i, (r, l, c) in enumerate(parts)],
        "targets": [{"frequencyHz": span, "allowedV": 0.05, "deltaA": 2}]
    }}


def parallel(f):
    w = TAU*f
    a, b = (complex(0.001, w*1e-9 - 1/(w*c)) for c in (10e-6, 0.1e-6))
    return a*b/(a+b)


def impedance_checks(run):
    train, test = load_s1p()
    r = statistics.median(z.real for f, z in train)
    l = statistics.median(z.imag/(TAU*f) for f, z in train)
    print(f"L4 测量点辨识得到 R = {r:.8g} Ω，L = {l*1e6:.8g} µH")
    pole = math.sqrt((1/10e-6 + 1/0.1e-6)/(2e-9))/TAU
    # 在解析极点两侧各 500 kHz 独立按 10 Hz 扫频，不读求解器极值作为搜索中心。
    ref_z, ref_f = max((abs(parallel(f)), f) for f in range(round(pole)-500000, round(pole)+500001, 10))
    for density in (8, 32, 128):
        for key, parts, span in (
            ("T20", [(0.02, 10e-9, 100e-9)], [1e5, 50e6]),
            ("T21", [(0.001, 1e-9, c) for c in (10e-6, 0.1e-6)], [1e5, 50e6]),
            ("L4", [(r, l, 0)], [1e6, 1e7]),
        ):
            result = run(f"{key}-{density}", pdn(key, parts, density, span))["response"]
            curve = result["points"]
            grid = [s["frequencyHz"] for s in curve]
            values = [complex(*s["zOhm"][0][0]) for s in curve]
            check(len(grid) >= density and all(a < b for a, b in zip(grid, grid[1:])), "频率网格不正确")
            check(all(abs(s["targetOhm"]-0.025) < 1e-12 for s in curve), "目标阻抗错误")
            for f, z in zip(grid, values):
                w = TAU*f
                ideal = {"T20": complex(0.02, w*1e-8 - 1/(w*1e-7)),
                         "T21": parallel(f), "L4": complex(r, w*l)}[key]
                check(abs(z-ideal) <= 1e-12 + 1e-8*abs(ideal), f"{key} 在 {f} Hz 复阻抗偏差超限")
            if key == "L4":
                errors = []
                for f, measured in test:
                    hi = max(1, bisect.bisect_left(grid, f))
                    check(hi < len(grid) and grid[hi-1] <= f <= grid[hi], "留出点超出求解范围")
                    t = (f-grid[hi-1])/(grid[hi]-grid[hi-1])
                    predicted = values[hi-1]*(1-t) + values[hi]*t
                    errors.append(abs(predicted/measured-1))
                # 固定版本的回归上界。不能把该上界作为新硬件测量的精度保证。
                median, worst = statistics.median(errors), max(errors)
                check(median < 0.02 and worst < 0.06, "L4 的留出点超出已登记基线")
                print(f"{key} 每十倍频 {density} 点，98 个留出点复数相对误差中位数 {median:.4%}，最大 {worst:.4%}")
            else:
                minimum = key == "T20"
                ref = (1/(TAU*math.sqrt(1e-15)), 0.02) if minimum else (ref_f, ref_z)
                peak = min((e for e in result["extrema"] if e["min"] == minimum),
                           key=lambda e: abs(e["frequencyHz"]-ref[0]))
                f, v = peak["frequencyHz"], peak["magnitudeOhm"]
                check(abs(f/ref[0]-1) < 0.01 and abs(v/ref[1]-1) < (0.01 if minimum else 0.03),
                      f"{key} 峰谷不符")
                print(f"{key} 每十倍频 {density} 点，实际 {len(grid)} 点，极值 {f:.4f} Hz、{v:.9g} Ω")


def receiver_checks(run):
    # 使用同一双线夹具。接收机输入已经在参考面上，不能再次经过 LISN 传递函数。
    n, fs = 8192, 8192000
    fixture = {"name": "端口合成电压", "pads": ["J1.1", "J1.2"], "ground": "共同参考地",
               "calibrationPlane": "接收机输入端", "supplyOhm": 0.1, "feedH": 5e-6,
               "couplingF": 1e-7, "terminationOhm": 50, "cableLengthM": 0.2,
               "cableOhmPm": 0.02, "cableHPm": 8e-7, "cableMutualHPm": 3e-7,
               "cableToGroundFPm": 1e-10, "returnOhm": 0.05, "returnH": 4e-8,
               "inputF": 60e-6, "inputEsrOhm": 0.006, "inputEslH": 2e-9, "maxHz": 40e6}
    for detector, sign in (("peak", 1), ("average", -1)):
        wave = [math.sqrt(2)*1e-3*math.cos(TAU*1e6*j/fs) for j in range(n)]
        for step in (10000, 5000, 2500):
            settings = {
                "schemaVersion": 1, "source": "同步双线合成单音，非硬件实测", "sampleHz": fs,
                "fixture": fixture, "excitation": {"type": "measured", "synchronous": True,
                    "plusV": wave, "minusV": [v*sign for v in wave], "antiAliasHz": 3.5e6},
                "receiver": {"bandHz": [900000, 1100000], "rbwHz": 20000, "stepHz": step,
                    "dwellS": 0.001, "detector": detector, "previewWindow": "hann",
                    "correctionDb": [0, 0], "delayS": [0, 0], "preCorrected": False, "noiseFloorDbuv": -20}
            }
            result = run(f"T22-{detector}-{step}", {"kind": "emi", "settings": settings})
            maxima = {m["channel"]: m for m in result["maxima"]}
            check(len(result["readings"]) == 4*(200000//step+1), "接收机扫描点数不正确")
            kept, cancelled = ("common", "differential") if sign == 1 else ("differential", "common")
            ref = 60 if sign == 1 else 60+20*math.log10(2)
            for ch, db in (("plus", 60), ("minus", 60), (kept, ref)):
                m = maxima[ch]
                check(m["frequencyHz"] == 1e6 and abs(m["dbuv"]-db) <= 0.1, "双线幅值或频率错误")
            check(maxima[cancelled]["rmsV"] <= 1e-9, "模式抵消超过 1 nV")
            label = "同相共模峰值" if sign == 1 else "反相差模平均"
            print(f"T22 步进 {step} Hz，{label} {maxima[kept]['dbuv']:.5f} dBµV")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT/"target/release/ddea.exe", help="本地命令行路径")
    parser.add_argument("--out", required=True, type=Path, help="新的输出目录")
    args = parser.parse_args()
    exe = args.cli.resolve(strict=True)
    dest = args.out.resolve()
    dest.mkdir(parents=True, exist_ok=False)

    def run(name, study):
        settings = dest/(name+".json")
        out = dest/name
        settings.write_text(json.dumps(study, ensure_ascii=False, allow_nan=False), encoding="utf-8")
        for action in (["analyze", "eka", "--settings", settings, "--out", out], ["verify", out]):
            proc = subprocess.run([exe, "pcb", *action], cwd=dest, capture_output=True,
                                  encoding="utf-8", timeout=90)
            check(proc.returncode == 0, f"{name} 执行失败 {proc.stderr or proc.stdout}")
        return json.loads((out/"result.json").read_bytes())

    impedance_checks(run)
    receiver_checks(run)
    print("T20～T22 共 15 次计算和重开通过。独立试片不能用于 EKA 同板实测签收。")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, KeyError, IndexError, StopIteration, subprocess.TimeoutExpired) as exc:
        sys.exit(f"电源与传导复核失败，原因为 {exc}")
