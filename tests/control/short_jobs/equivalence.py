"""U0 与候选短窗的独立记录对照，限定为 V06 和 C 的 1 ms 完整作业。"""
import argparse
import json
from collections import Counter
from hashlib import sha256
from itertools import zip_longest
from pathlib import Path


EXCLUDED = ("manifest.runId", "manifest.projectRoot", "manifest.worker.pid")
PARTS = ("snapshot/input.json", "waves/1.json", "waves/2.json", "events.jsonl",
         "waves/1.index.json", "waves/2.index.json", "metrics.json", "diagnostics.jsonl")


def _check(condition, message):
    if not condition:
        raise ValueError(message)


def _same(left, right, where):
    """按顺序报告首次不同的字段，保留整数、浮点、布尔和负零的区别。"""
    if type(left) is type(right):
        if isinstance(left, dict):
            for key in dict.fromkeys((*left, *right)):
                _check(key in left and key in right, f"{where}/{key} 缺少字段")
                _same(left[key], right[key], f"{where}/{key}")
            return
        if isinstance(left, list):
            for i, (a, b) in enumerate(zip(left, right)):
                name = f"第 {a['s']} 帧" if where.endswith("/frames") else str(i)
                _same(a, b, f"{where}/{name}")
            _check(len(left) == len(right), f"{where} 长度不同，参考 {len(left)}，实测 {len(right)}")
            return
        if left == right and (not isinstance(left, float) or left.hex() == right.hex()):
            return
    raise ValueError(f"{where} 首差，参考 {left!r}，实测 {right!r}")


def _manifest(folder):
    m = json.loads((folder / "manifest.json").read_bytes())
    worker = m["worker"]
    _check(m.pop("runId") and m.pop("projectRoot") and worker.pop("pid") > 0,
           f"{folder} 缺少运行身份信息")
    return m


def _identical(path, left, right):
    if left == right:
        return
    if path.endswith(".jsonl"):
        for i, (a, b) in enumerate(zip_longest(left.splitlines(), right.splitlines()), 1):
            _check(a is not None and b is not None, f"{path} 第 {i} 行缺失或多余")
            if a != b:
                event = json.loads(a)
                _same(event, json.loads(b), f"{path} 第 {i} 行，第 {event.get('s', '?')} 帧")
    else:
        _same(json.loads(left), json.loads(right), path)
    index = next(i for i, pair in enumerate(zip_longest(left, right)) if pair[0] != pair[1])
    raise ValueError(f"{path} 字节首差，偏移 {index}")


def _fnv(data):
    value = 14695981039346656037
    for byte in data:
        value = ((value ^ byte) * 1099511628211) & 0xffffffffffffffff
    return value


def _validate(m, raw):
    worker = m["worker"]
    _check(m["status"] == "completed" and m["recordComplete"] is True and m["simulated"] is True
           and m["engine"] == "circuit-l1/1" and m["executor"] == "worker"
           and m["S"] == m["D"] == m["lastSeen"] == worker["samples"] == worker["steps"] == 101,
           "清单不是完整的 101 帧短作业")
    _same(m["digest"], json.loads(raw["snapshot/input.json"])["digest"], "快照摘要")
    _same(worker["samplePeriod"], 1e-5, "采样周期")
    _same(worker["endTime"], .001, "终止时刻")
    units = {c["id"]: c["unit"] for c in worker["channels"]}
    _check(len(units) == len(worker["channels"]) and len(units) in (6, 15), "通道数量或标识异常")
    rows, events = [], []
    lines = raw["events.jsonl"].splitlines(keepends=True)
    offset = 0
    for part, first, last in ((1, 1, 64), (2, 65, 101)):
        data = raw[f"waves/{part}.json"]
        wave = json.loads(data)
        _same(wave["signals"], units, f"块 {part} 通道")
        _check(wave["block"] == part and wave["timeUnit"] == "s"
               and len(wave["frames"]) == last-first+1, f"块 {part} 长度、序号或时间单位异常")
        begin = len(events)
        for row in wave["frames"]:
            s = len(rows)+1
            _check(row["s"] == s and row["time"] == (s-1)*1e-5 and row["microstep"] == 0,
                   f"第 {s} 帧序号、时刻或微步异常")
            _check(row["units"] == units and row["values"].keys() == units.keys(), f"第 {s} 帧通道不完整")
            for i, item in enumerate(row["events"]):
                _check(len(events) < len(lines), f"第 {s} 帧事件流提前结束")
                event = json.loads(lines[len(events)])
                expected = dict(item, eventIndex=i, s=s, time=row["time"], microstep=row["microstep"])
                _same(expected, event, f"第 {s} 帧事件 {i}")
                events.append(event)
            rows.append(row)
        chunk = b"".join(lines[begin:len(events)])
        bounds = dict(first=first, last=last)
        span = dict(bounds, bytes=len(chunk), count=len(events)-begin, offset=offset, fnv1a64=_fnv(chunk))
        expected = dict(bounds, block=part, events=span, version=1, waveBytes=len(data), waveFnv1a64=_fnv(data))
        _same(expected, json.loads(raw[f"waves/{part}.index.json"]), f"块 {part} 索引")
        offset += len(chunk)
    _same(worker["planDigest"], rows[0]["planDigest"], "首帧计划摘要")
    _check(len(events) == len(lines) == (646 if len(units) == 15 else 0), "短窗事件总数异常")
    _same(dict(samples=101, events=len(events), lastTime=.001), json.loads(raw["metrics.json"]), "记录指标")
    return rows, events


def compare(reference: Path, candidate: Path) -> dict:
    """传入两个含 manifest.json 的目录。只读取持久记录，不比较外部命令耗时。"""
    try:
        reference, candidate = Path(reference), Path(candidate)
        m = _manifest(reference)
        _same(m, _manifest(candidate), "manifest")
        raw = {}
        for folder in (reference, candidate):
            names = {f.name for f in (folder / "waves").iterdir()}
            _check(names == {Path(p).name for p in PARTS if p.startswith("waves/")},
                   f"{folder} 波形目录中的文件不全或多余")
        for part in PARTS:
            raw[part] = (reference / part).read_bytes()
            _identical(part, raw[part], (candidate / part).read_bytes())
        # 两份记录逐字节相同后只做一次独立完整性核验。
        rows, events = _validate(m, raw)
        transitions = {key: [r["time"] for prev, r in zip(rows, rows[1:])
                             if prev["values"][key] != r["values"][key]]
                       for key in ('Y["fast"]', 'Y["slow"]') if key in rows[0]["values"]}
        if not events:
            _same({'Y["fast"]': [.0002], 'Y["slow"]': [.0002]}, transitions, "双速率保持值变化")
        return dict(ok=True, frames=len(rows), events=len(events), channels=len(m["worker"]["channels"]),
                    digest=m["digest"], planDigest=m["worker"]["planDigest"], firstDifference=None,
                    eventSources=dict(Counter(event["source"] for event in events)), transitions=transitions,
                    framesSha256=sha256(raw["waves/1.json"] + raw["waves/2.json"]).hexdigest(),
                    eventsSha256=sha256(raw["events.jsonl"]).hexdigest(), excluded=list(EXCLUDED),
                    identicalFiles=list(PARTS))
    except (OSError, KeyError, IndexError, TypeError, AttributeError, json.JSONDecodeError) as exc:
        raise ValueError(f"短作业记录缺失或无效，{exc}") from exc


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path, help="参考记录目录")
    parser.add_argument("candidate", type=Path, help="待核记录目录")
    args = parser.parse_args()
    try:
        print(json.dumps(compare(args.reference, args.candidate), ensure_ascii=False, indent=2))
    except ValueError as error:
        parser.exit(1, f"等价性核对失败，{error}\n")
