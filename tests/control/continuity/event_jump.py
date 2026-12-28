"""UC22 仅供离线验证。用 M3 锁存电压和独立控制块重放重建下一事件，不推进模拟电路。"""
import argparse
import json
import math
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "tools"))
from control_independent_acceptance import frames
from control_evidence import read, check, digest


def equal(actual, expected, where):
    mismatch = type(actual) is not type(expected) or actual != expected
    if not mismatch and isinstance(expected, (dict, list)):
        mismatch = json.dumps(actual, sort_keys=True, allow_nan=False) != json.dumps(
            expected, sort_keys=True, allow_nan=False)
    if mismatch:
        raise ValueError(f"{where} 首差，期望 {expected!r}，实测 {actual!r}")


def verify_fields(actual, expected, where):
    for k, v in expected.items():
        equal(actual.get(k), v, f"{where}/{k}")


def load_stream(folder, plan):
    manifest = read(folder / "manifest.json")
    verify_fields(manifest, dict(status="completed", recordComplete=True, D=2001, S=2001), folder.name)
    equal(manifest["worker"]["planDigest"], plan, f"{folder.name}/计划")
    rows = frames(folder)
    equal(len(rows), 2001, f"{folder.name}/帧数")
    stream = []
    with (folder / "events.jsonl").open("rb") as log:
        for s, row in enumerate(rows, 1):
            verify_fields(row, dict(s=s, time=(s-1)/100000, microstep=0), f"{folder.name}/帧{s}")
            for index, event in enumerate(row["events"]):
                expected = dict(event, s=s, eventIndex=index, microstep=0, time=row["time"])
                line = log.readline()
                actual = json.loads(line) if line else None
                equal(actual, expected, f"第 {s} 帧第 {index} 个事件")
                stream.append(actual)
        check(not log.read(), "独立事件文件末尾含多余记录")
    return rows, stream


def jump(kind, samples, blocks, errors):
    """仅限固定的升沿对齐 M3 方案。每周期直接访问装载、锁存、转换、写回和比较时刻。"""
    active = shadow = 50
    last_voltage, last_command = 0., .5
    integral, filtered = 0., 0.
    for i, raw in enumerate(samples):
        base = i * 100
        if base == 50000:
            yield base, "load", dict(left=12., right=6.)
        yield base, "pwm.load", dict(left=active, right=shadow, enable=1., period=100, version=0)
        active = shadow
        yield base, "gate.duty", dict(left=0., right=1.)
        yield base, "adc.trigger", dict(left=0, right=1)
        yield base+1, "adc.latch", dict(left=raw, right=raw, sample=raw, sourceTick=base)
        code = math.floor(min(24., max(0., raw)) * 4095 / 24 + .5)
        voltage = code / 4095 * 24
        yield base+3, "adc.ready", dict(sourceTick=base, code=code, sample=raw, left=last_voltage,
                                         right=voltage, saturated=not 0 <= raw <= 24)
        last_voltage = voltage
        yield base+3, "isr.start", dict(sourceTick=base, left=0, right=1, writeTick=base+11, dtTicks=100,
                                         readyTick=base+3, deadlineTick=base+100, missedDeadline=False)
        control, enable, error = blocks[3*i:3*i+3]
        # 同一锁存电压驱动独立差分式。比较寄存器只取预测值，不使用实际写回命令。
        e = 12. - voltage
        updated = integral + 10 * 1e-5 * e
        if kind == "PI":
            predicted = .5 + .0199 * e + updated
        else:
            predicted = .5 + .02 * e + integral + .04 * (e - filtered)
            filtered += (1 - math.exp(-.2)) * (e - filtered)
            check(abs(filtered - control["state"]["filter"]) < 1e-12, f"第 {i+1} 拍滤波状态不同")
        integral = updated
        check(abs(integral - control["state"]["integral"]) < 1e-12, f"第 {i+1} 拍积分状态不同")
        command = control["right"]
        errors.append(abs(command-predicted))
        check(errors[-1] < 1e-12, f"第 {i+1} 拍控制命令不同")
        equal(enable["right"], 1., f"第 {i+1} 拍使能")
        equal(error["inputs"]["in2"], voltage, f"第 {i+1} 拍独立控制图输入")
        outputs = {"duty": command, "enable": 1.}
        yield base+3, "control.sample", dict(sourceTick=base, dtTicks=100, path=["ctrl_pi"],
                                            inputs={"reference": 12., "measurement": voltage},
                                            left={"duty": last_command, "enable": float(i > 0)},
                                            outputs=outputs, right=outputs)
        for source, event in zip(("controller.out", "enabled.out", "error.out"), (control, enable, error)):
            equal(event["source"], source, f"第 {i+1} 拍独立控制图")
            equal(event["tick"], (base+3)*100000, f"第 {i+1} 拍独立采样")
            values = {k: event[k] for k in ("inputs", "left", "right", "state")}
            yield base+3, source, dict(values, sequence=i, path=["ctrl_pi"], clockId="sample")
        shadow = math.floor(predicted * 100 + .5)
        check(11 < shadow < 100, "当前离线参考仅覆盖写回先于比较且无死区的 M3 工况")
        yield base+11, "isr.write", dict(sourceTick=base, shadow=shadow, shadowPeriod=100,
                                          left=last_command, right=command, enable=1.)
        last_command = command
        yield base+active, "pwm.compare", dict(left=active, right=active, down=False)
        yield base+active, "gate.duty", dict(left=1., right=0.)


def compare(kind, events, blocks, rows):
    samples = [e["left"] for e in events if e["source"] == "adc.latch"]
    equal(len(samples), 2000, "锁存数")
    equal(len(blocks), 6000, "独立回放块事件数")
    errors = []
    agenda = jump(kind, samples, blocks, errors)
    visited, counts = set(), Counter()
    changes = []
    for n, ((tick, source, fields), actual) in enumerate(zip(agenda, events, strict=True)):
        visited.add(tick)
        counts[source] += 1
        if source not in ("gate.duty", "load"):
            fields["tick"] = tick * 100000
            if not source.endswith(".out"):
                fields.update(drive="duty", hardwareTick=tick)
        fields.update(s=1+(tick+99)//100, source=source, eventTime=tick/10000000, microstep=0)
        verify_fields(actual, fields, f"事件 {n}，tick {tick}，{source}")
        if source == "pwm.load" and fields["left"] != fields["right"]:
            changes.append(tick)
    for i, row in enumerate(rows):
        expected = {'G["duty"]': float(i < 2000), 'Y["enable"]': 1.,
                    'Y["duty"]': blocks[3*i-3]["right"] if i else .5,
                    'Y["reference"]': 12. if i else 0.,
                    'Y["measurement"]': blocks[3*i-1]["inputs"]["in2"] if i else 0.}
        verify_fields(row["values"], expected, f"第 {i+1} 帧")
    check(changes and len(visited) == 10000, "未覆盖比较寄存器变化或下一事件数异常")
    return dict(events=len(events), ticks=200000, visited=len(visited), counts=dict(counts),
                changes=len(changes), firstChangedTick=changes[0], firstDifference=None, maxCommandError=max(errors))


def audit(directory, expected):
    summary = read(directory / "report.json")
    verify_fields(summary, dict(ok=True, sha256=expected), "贯穿样板")
    check(len(expected) == 64 and all(c in "0123456789abcdef" for c in expected), "需要填写候选 ZIP 摘要")
    fixture = read(ROOT / "tests/control/unified/joint/m3.ddec")["experiment"]
    result = dict(archive=expected, sourceReport=digest(directory / "report.json"), script=digest(Path(__file__)))
    for kind in ("PI", "PID"):
        base = directory / kind
        case = summary[kind]["m3"]
        model = read(base / "m3.ddec")
        equal(model["experiment"], fixture, f"{kind}/实验")
        equal(model["instances"][0]["overrides"], summary[kind]["overrides"], f"{kind}/参数")
        rows, events = load_stream(base / "m3", case["planDigest"])
        _, blocks = load_stream(base / "m3-standalone", case["replayPlanDigest"])
        result[kind] = compare(kind, events, blocks, rows)
        result[kind].update(tickStream=digest(base/"m3/events.jsonl"),
                            standaloneStream=digest(base/"m3-standalone/events.jsonl"))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="已通过的贯穿样板完整证据目录")
    parser.add_argument("--sha256", required=True, help="预先核对的候选 ZIP 摘要")
    parser.add_argument("--out", type=Path, help="另存新报告，不覆盖既有文件")
    args = parser.parse_args()
    report = audit(args.directory, args.sha256)
    data = json.dumps(report, indent=2, ensure_ascii=False, allow_nan=False)
    if args.out:
        with args.out.open("x", encoding="utf8", newline="\n") as output:
            output.write(data + "\n")
    print(data)
