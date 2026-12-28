"""UC02：从独立夹具运行旧工作负载，逐帧核对冻结重放并验证拒绝路径。"""

import hashlib
import json
import shutil
from pathlib import Path

from control_evidence import digest as _sha, invoke, read as _read, write as _write


# 仅复制已纳入版本控制的输入，避免读取工作台生成的迁移副本和历史作业。
_BUCK = ("app/fixtures/a3/v06_buck_coupled", "buck_coupled.ddec",
         "buck-model.json", "buck_pi.ddea", "buck_circuit_entry.ddec", "buck_control_entry.ddea")
_CASES = (
    ("g1", "buck-g1", 2001, "buck.ddec", ("g1/acceptance", "buck.ddec", "model.json")),
    ("v06-circuit", "buck-g1", 2001, "buck_circuit_entry.ddec", _BUCK),
    ("v06-control", "buck-g1", 2001, "buck_control_entry.ddea", _BUCK),
    ("instances", "instance-samples", 4, "entry.ddea", ("platform/p3", "root.ddec", "entry.ddea", "block.ddea")),
    ("pi", "pi-samples", 7, "pi.ddea", ("platform/fixtures", "pi.ddea")),
    ("stimulus", "stimulus", 5, "buck.ddec", ("platform/fixtures", "buck.ddec", "buck-model.json")),
    ("circuit", "circuit-l1", 2001, "buck_control_entry.ddea", _BUCK),
)


def _first_diff(path, left, right):
    """沿首处差异向下定位，避免把整个波形块写进摘要。"""
    if isinstance(left, dict) and isinstance(right, dict):
        for key in sorted(left.keys() | right.keys()):
            a, b = left.get(key, "（缺失）"), right.get(key, "（缺失）")
            if a != b:
                return _first_diff(f"{path}/{key}", a, b)
    if isinstance(left, list) and isinstance(right, list):
        for i, (a, b) in enumerate(zip(left, right)):
            if a != b:
                return _first_diff(f"{path}/{i}", a, b)
        return _first_diff(path + "/长度", len(left), len(right))
    return {"path": path, "expected": left, "actual": right}


class _Audit:
    def __init__(self, cli, out):
        self.cli = cli
        self.out = out
        self.report = {"id": "UC02", "ok": False, "cases": {}, "comparisons": [],
                       "rejections": [], "commands": [], "firstDifference": None}

    def equal(self, path, expected, actual, **context):
        if expected != actual or type(expected) is not type(actual):
            diff = _first_diff(path, expected, actual)
            self.report["firstDifference"] = {**context, **diff}
            raise ValueError(f"UC02 首处差异位于 {diff['path']}")

    def invoke(self, name, *args, status=0, code=None, pointer=None):
        self.report["commands"].append(name + ".command.json")
        try:
            log = invoke(self.out, name, self.cli, *args, cwd=self.out, expected=status)
        except ValueError:
            # CLI 自己检出重放差异时仍会留下本次生成的记录，继续追到具体帧及字段。
            if args[0] == "replay" and not status and (args[-1] / "manifest.json").is_file():
                self.compare(args[1], args[-1], _read(args[1] / "manifest.json")["S"])
            raise
        reply = _read(log)
        self.equal(name + "/ok", status == 0, reply["ok"])
        if code:
            diagnostic = reply["diagnostics"][0]
            self.equal(name + "/code", code, diagnostic["code"])
            if pointer is not None:
                self.equal(name + "/pointer", pointer, diagnostic["pointer"])
            self.equal(name + "/误报重放成功", False, reply.get("match", False))
            # 空样本会在工作进程启动后失败。其他反例必须在创建输出目录前拒绝。
            self.equal(name + "/输出目录", status == 6, args[-1].exists())
            self.report["rejections"].append({"command": name, "exitCode": status, "code": code,
                                              "pointer": diagnostic["pointer"], "outputCreated": status == 6})
        return reply

    def check_record(self, directory, reply, kind, count, digest):
        name = directory.name
        manifest = _read(directory / "manifest.json")
        engine = {"buck-g1": "buck-g1/1", "circuit-l1": "circuit-l1/1"}.get(kind, "sample-worker/1")
        fields = {"digest": digest, "executor": "worker", "simulated": engine != "sample-worker/1",
                  "S": count, "D": count}
        for key, value in fields.items():
            self.equal(f"{name}/回复/{key}", value, reply[key])
        for key, value in {**fields, "format": "ddea.p2/1", "engine": engine, "status": "completed",
                           "recordComplete": True, "authorization": "builtin-only",
                           "runId": reply["runId"], "lastSeen": count}.items():
            self.equal(f"{name}/清单/{key}", value, manifest[key])
        self.equal(name + "/workload", kind, reply["workload"])
        self.equal(name + "/快照摘要", digest, _read(directory / "snapshot/input.json")["digest"])
        worker = {k: v for k, v in manifest["worker"].items() if k != "pid"}
        self.equal(name + "/工作进程/steps", count, worker["steps"])
        self.equal(name + "/工作进程/workload", kind, worker["workload"])
        if kind == "buck-g1":
            self.equal(name + "/控制模式", "pi", worker["mode"])
        return worker

    def compare(self, left, right, count):
        label = f"{left.name} → {right.name}"
        snapshot = _read(left / "snapshot/input.json")
        self.equal(label + "/冻结输入", snapshot, _read(right / "snapshot/input.json"))
        kind = snapshot["model"]["experiment"]["workload"]["kind"]
        plan_digest = _read(left / "manifest.json")["worker"].get("planDigest")
        seen = events = 0
        waves = hashlib.sha256()
        blocks = sorted((p.name for p in (left / "waves").glob("*.json") if p.stem.isdigit()),
                        key=lambda x: int(x[:-5]))
        self.equal(label + "/块序号", [f"{n}.json" for n in range(1, len(blocks) + 1)], blocks)
        self.equal(label + "/波形目录", sorted(p.name for p in (left / "waves").iterdir()),
                   sorted(p.name for p in (right / "waves").iterdir()))
        with (left / "events.jsonl").open("rb") as a, (right / "events.jsonl").open("rb") as b:
            for block in blocks:
                raw = (left / "waves" / block).read_bytes()
                waves.update(raw)
                frames = json.loads(raw)["frames"]
                copies = _read(right / "waves" / block)["frames"]
                self.equal(label + "/" + block + "/帧数", len(frames), len(copies))
                for frame, copy in zip(frames, copies):
                    seen += 1
                    context = {"s": seen, "time": frame["time"]}
                    self.equal(label + "/提交序号", seen, frame["s"], **context)
                    self.equal(label + "/微步", 0, frame["microstep"], **context)
                    self.equal(label + "/帧", frame, copy, **context)
                    if kind == "circuit-l1":
                        self.equal(label + "/首帧摘要", plan_digest if seen == 1 else None, frame.get("planDigest"), **context)
                    for i, event in enumerate(frame["events"]):
                        expected = {**event, **context, "microstep": 0, "eventIndex": i}
                        for stream in (a, b):
                            line = stream.readline()
                            self.equal(label + "/事件", expected, json.loads(line) if line else None, **context)
                        events += 1
            self.equal(label + "/多余事件", False, bool(a.read(1) or b.read(1)))
        self.equal(label + "/总帧数", count, seen)
        self.equal(label + "/事件非空", True, events > 0)
        metrics = _read(left / "metrics.json")
        self.equal(label + "/事件数", events, metrics["events"])
        self.equal(label + "/采样数", seen, metrics["samples"])
        self.equal(label + "/统计", metrics, _read(right / "metrics.json"))
        self.report["comparisons"].append({"left": left.name, "right": right.name, "frames": seen,
                                           "events": events, "maxAbsError": 0, "firstDifference": None,
                                           "wavesSha256": waves.hexdigest(), "eventsSha256": _sha(left / "events.jsonl")})
        return blocks[-1]

    def reject_tail(self, name, original, block):
        broken = self.out / (name + "-truncated")
        shutil.copytree(original, broken)
        tail = broken / "waves" / block
        index = _read(tail.with_suffix(".index.json"))
        with tail.open("r+b") as stream:
            stream.truncate(index["waveBytes"] - 1)
        self.invoke(name + "-tail", "replay", broken, "--out", self.out / (name + "-tail-output"),
                    status=3, code="record.incomplete", pointer="/D")
        self.report["rejections"][-1].update({"block": index["block"], "firstAffectedFrame": index["first"],
                                               "expectedPrefix": index["first"] - 1, "removedBytes": 1})

    def invalidate(self, name, kind, source, entry):
        bad = _read(source)
        workload = bad["experiment"]["workload"]
        status, code, pointer = 5, "trust.denied", "/experiment/workload"
        if name == "g1":
            workload["mode"] = "unknown"
            pointer += "/mode"
        elif kind == "buck-g1":
            bad["connections"].pop()
            pointer = "/connections"
        elif kind == "circuit-l1":
            bad["experiment"]["controls"] = [{"id": "invalid", "type": "Gain", "gain": 1, "inputs": ["missing"]}]
            status, code, pointer = 2, "circuit.compile", ""
        else:
            workload["samples"] = []
            if kind != "instance-samples":
                status, code, pointer = 6, "run.failed", ""
        _write(source, bad)
        shutil.copyfile(source, self.out / (name + "-invalid" + source.suffix))
        failed = self.out / (name + "-failed")
        result = self.invoke(name + "-invalid", "run", entry, "--out", failed, status=status, code=code, pointer=pointer)
        if status == 6:
            self.equal(name + "/空样本诊断", True, "1..100000" in result["diagnostics"][0]["message"])
            manifest = _read(failed / "manifest.json")
            for key, value in {"status": "failed", "recordComplete": False, "D": 0, "S": None}.items():
                self.equal(f"{name}/失败清单/{key}", value, manifest[key])
            self.invoke(name + "-failed-replay", "replay", failed, "--out", self.out / (name + "-failed-output"),
                        status=3, code="record.invalid")

    def case(self, root, name, kind, count, entry_name, fixture):
        folder, source_name, *files = fixture
        work = self.out / (name + "-input")
        work.mkdir()
        for filename in (source_name, *files):
            shutil.copyfile(root / "tests" / folder / filename, work / filename)
        source, entry = work / source_name, work / entry_name
        if kind == "circuit-l1":
            model = _read(source)
            model["experiment"]["workload"]["kind"] = kind
            _write(source, model)
        validation = self.invoke(name + "-validate", "validate", entry)
        digest = validation["digest"]
        original, replay = self.out / name, self.out / (name + "-replay")
        run = self.invoke(name + "-run", "run", entry, "--out", original)
        worker = self.check_record(original, run, kind, count, digest)
        if kind == "circuit-l1":
            plan = self.invoke(name + "-compile", "compile", entry, "--target", "L1", "--explain")
            self.equal(name + "/计划版本", "ddea.circuit-plan/1", plan["format"])
            for key in ("planDigest", "channels"):
                self.equal(name + "/" + key, plan[key], worker[key])
                self.equal(name + "/运行/" + key, plan[key], run[key])
        if name.startswith("v06-"):
            pi = validation["plan"]["instances"][1]["effective"]["parameters"]
            self.equal(name + "/PI", {"kp": 0.01, "ki": 10.0, "bias": 0.5}, pi)
            self.equal(name + "/工作进程/PI", pi, worker["pi"])

        # 在隔离副本仍有错误时重放，证明只消费冻结快照。随后恢复副本，方便独立复跑。
        saved = source.read_bytes()
        try:
            self.invalidate(name, kind, source, entry)
            reply = self.invoke(name + "-repeat", "replay", original, "--out", replay)
        finally:
            source.write_bytes(saved)
        self.equal(name + "/重放", True, reply["match"])
        self.equal(name + "/执行计划", worker, self.check_record(replay, reply, kind, count, digest))
        tail = self.compare(original, replay, count)
        self.reject_tail(name, original, tail)
        if name == "g1":
            resource = work / "model.json"
            before = resource.read_bytes()
            try:
                resource.write_bytes(before + b" ")
                self.invoke("g1-resource", "replay", original, "--out", self.out / "g1-resource-output",
                            status=3, code="resource.changed", pointer="/resources/0/sha256")
                self.report["rejections"][-1].update({"change": "模型文件末尾追加一个空格", "changedSha256": _sha(resource)})
            finally:
                resource.write_bytes(before)
        self.report["cases"][name] = {"workload": kind, "digest": digest, "plan": worker,
                                      "source": entry.relative_to(self.out).as_posix(),
                                      "inputs": {p.name: _sha(p) for p in sorted(work.iterdir())},
                                      "engine": _read(original / "manifest.json")["engine"],
                                      "simulated": run["simulated"], "frames": count, "status": "通过"}


def run(root: Path, cli: Path, out: Path) -> dict:
    """由统一基线入口传入仓库、实际命令行程序和独占空目录。"""
    if any(out.iterdir()):
        raise ValueError("UC02 必须使用新的证据目录。")
    check = _Audit(cli.resolve(), out.resolve())
    report = check.report
    try:
        for case in _CASES:
            check.case(root, *case)
        a, b = "v06-circuit", "v06-control"
        check.equal("V06/双入口实例计划", _read(out / (a + "-validate.out"))["plan"],
                    _read(out / (b + "-validate.out"))["plan"])
        check.equal("V06/双入口执行计划", report["cases"][a]["plan"], report["cases"][b]["plan"])
        check.compare(out / a, out / b, report["cases"][a]["frames"])
        report["ok"] = True
        return report
    except Exception as exc:
        if report["firstDifference"] is None:
            report["firstDifference"] = {"error": str(exc)}
        raise
    finally:
        _write(out / "report.json", report)
