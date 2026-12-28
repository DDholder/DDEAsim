"""UC30 命令行对照。仅在证据目录创建副本，独立控制副本不代表桌面已完成升级。"""

from copy import deepcopy
from pathlib import Path
import shutil

if __package__:
    from .control_evidence import ROOT, check, digest, invoke, read, write
else:
    from control_evidence import ROOT, check, digest, invoke, read, write


FIXTURES = ROOT / "tests/control/unified/legacy"


def _hashes(folder):
    return {p.relative_to(folder).as_posix(): digest(p)
            for p in sorted(folder.rglob("*")) if p.is_file()}


def _cli(folder, key, cli, *args, status=0):
    reply = read(invoke(folder, key, cli, *args, cwd=folder, expected=status, timeout=60))
    check(reply["ok"] == (status == 0), f"{key} 的成功状态与退出码冲突")
    return reply


def _inspect(folder, key, cli, path, mode="legacy"):
    before = digest(path)
    report = _cli(folder, key, cli, "compile", path, "--target", "control", "--explain")
    check(report["migration"]["readOnly"] and report["stage"] == "structural"
          and report["plan"]["mode"] == mode and not report["diagnostics"]
          and report["planDigest"] == report["plan"]["digest"] and digest(path) == before,
          f"{key} 结构预览改变了原件或未明确执行模式")
    return report


def _run(folder, key, cli, path, replay=False, engine="circuit-l1/1"):
    dest = folder / key
    result = _cli(folder, key, cli, "replay" if replay else "run", path, "--out", dest)
    manifest = read(dest / "manifest.json")
    snapshot = read(dest / "snapshot/input.json")
    check((not replay or result["match"]) and result["simulated"] and manifest["simulated"]
          and manifest["engine"] == engine and manifest["status"] == "completed"
          and manifest["recordComplete"] and manifest["runId"] == result["runId"]
          and result["digest"] == snapshot["digest"] == manifest["digest"]
          and manifest["worker"]["planDigest"] == result["planDigest"],
          f"{key} 未真实完成，或模型、计划、引擎与清单不符")
    count = len(list((dest / "waves").glob("*.index.json")))
    frames = [f for block in range(1, count + 1)
              for f in read(dest / f"waves/{block}.json")["frames"]]
    check(len(frames) == result["D"] == result["S"] == manifest["D"] == manifest["S"]
          and frames[0]["planDigest"] == result["planDigest"]
          and all(f["s"] == i for i, f in enumerate(frames, 1)),
          f"{key} 的提交序号、帧数或首帧摘要不符")
    if replay:
        check(snapshot == read(path / "snapshot/input.json"), f"{key} 未按旧快照重放")
    return frames, result


def _compare(reference, actual, label, ignore_plan=False):
    check(len(reference) == len(actual), f"{label} 的帧数不同")
    for left, right in zip(reference, actual):
        if ignore_plan:
            left, right = dict(left), dict(right)
            left.pop("planDigest", None)
            right.pop("planDigest", None)
        check(left == right, f"{label} 第 {left['s']} 帧首次不同，时刻 {left['time']} s")


def _unified(doc, period):
    # 只迁移 B 的控制子图。原电气支路仍由显式周期的 .ddec 副本运行。
    exp = doc["experiment"]
    clocks, blocks = [], []
    for order, src in enumerate(exp["controls"]):
        block = dict(src)
        clock = block["id"]
        clocks.append(dict(clockId=clock, period=block.pop("period"), microstep=order))
        block.pop("inputs", None)
        if block["type"] == "PI":
            # B 的实际输入非负，整个试验积分小于 0.2，显式范围不会施加限幅。
            block.update(initialIntegral=block.pop("initial"), min=0, max=1)
        blocks.append(dict(block, clockId=clock))

    def link(a, b, transfer):
        return {"from": {"componentId": a, "portId": "out"},
                "to": {"componentId": b, "portId": "in"}, "transfer": transfer}

    # 单位延时先读取本拍参考，再发布给 PI。慢速抽取从第 0 拍开始。
    transfer = ({"kind": "decimate", "phase": 0, "filter": "none"}
                if period > 1e-5 else {"kind": "hold"})
    return {"schemaVersion": doc["schemaVersion"], "interfaceVersion": doc["interfaceVersion"],
            "kind": "control", "projectId": doc["projectId"] + "-explicit", "ports": [],
            "clocks": clocks, "components": blocks,
            "controlLinks": [link("ref", "delayed", transfer),
                             link("delayed", "integral", {"kind": "hold"})],
            "experiment": {"workload": {"kind": "control-unified"},
                           "samplePeriod": exp["samplePeriod"], "endTime": exp["endTime"]}}


def _copy_b(folder, cli, old_cli, source, before, inspection):
    tasks = {t["clockId"]: t for t in inspection["plan"]["tasks"]}
    period = tasks["legacy:delayed"]["period"]
    doc = read(source)
    us = round(period * 1e6)
    changes = inspection["migration"]["changes"]
    check(period == doc["experiment"]["samplePeriod"] and us in (10, 50)
          and any("delayed" in hint and "隐式周期" in hint and f"{period:.5f} s" in hint for hint in changes),
          "B 的隐式周期与只读提示不一致")
    explicit = deepcopy(doc)
    delay = next(b for b in explicit["experiment"]["controls"] if b["id"] == "delayed")
    check("period" not in delay, "输入应包含隐式延时周期")
    delay["period"] = period
    path = folder / "explicit.ddec"
    write(path, explicit)
    preview = _inspect(folder, "explicit-preview", cli, path)
    check(preview["plan"]["tasks"] == inspection["plan"]["tasks"]
          and not any("隐式周期" in msg for msg in preview["migration"]["changes"]),
          "周期显式化后任务时序改变或仍有隐式周期")
    for key, program in (("explicit", cli), ("old-explicit", old_cli)):
        frames, _ = _run(folder, key, program, path)
        _compare(before, frames, key, ignore_plan=True)
    # 改记录间隔时，副本继续使用已固定的任务周期。
    sampled = deepcopy(explicit)
    sampled["experiment"]["samplePeriod"] = 1e-5 if us == 50 else 5e-5
    write(folder / "resampled.ddec", sampled)
    rows, _ = _run(folder, "resampled", cli, folder / "resampled.ddec")
    original = {round(f["time"] * 1e6): f["values"] for f in before}
    changed = {round(f["time"] * 1e6): f["values"] for f in rows}
    shared = sorted(original.keys() & changed.keys())
    check(shared == [0, 50, 100, 150, 200] and all(original[t] == changed[t] for t in shared),
          "改变记录网格后原控制轨迹漂移")

    graph = folder / "unified.ddea"
    write(graph, _unified(explicit, period))
    control = _inspect(folder, "unified-preview", cli, graph, "unified")
    engine = "control-unified/1"
    unified, result = _run(folder, "unified", cli, graph, engine=engine)
    repeated, _ = _run(folder, "unified-replay", cli, folder / "unified", True, engine)
    _compare(unified, repeated, "统一控制副本重放")
    check(len(unified) == len(before) and result["planDigest"] == control["planDigest"],
          "统一控制副本的帧数或计划不符")
    events = [e for f in unified for e in f["events"]]
    for name, step in (("ref", 10), ("delayed", us), ("integral", 10)):
        ticks = [e["tick"] for e in events if e["source"] == name + ".out"]
        check(ticks == [k * 1_000_000 for k in range(0, 200, step)], f"{name} 的任务时标改变")
    for old, new in zip(before, unified):
        t = round(old["time"] * 1e6)
        expected = max(0, min(t, 190) - us + 10) / 1000
        check(abs(new["time"] - old["time"]) <= 1e-15
              and abs(new["values"]["integral.out"] - expected) < 1e-12
              and all(new["values"][k + ".out"] == old["values"][f'Y["{k}"]']
                      for k in ("ref", "delayed", "integral")), f"B 在 {t} µs 的数值改变")
    denied = _cli(folder, "unsupported", old_cli, "run", graph, "--out", folder / "unsupported", status=5)
    check(denied["diagnostics"][0]["code"] == "trust.denied" and not (folder / "unsupported").exists(),
          "原 CLI 未阻断未支持的统一图")
    return {"periodUs": us, "sharedSamplesUs": shared, "lastIntegral": unified[-1]["values"]["integral.out"],
            "explicitSha256": digest(path), "unifiedSha256": digest(graph),
            "planDigest": control["planDigest"], "events": len(events), "oldUnified": "trust.denied",
            "scope": "显式周期电路副本及独立控制图，控制图不含原电气支路"}


def _damage(folder, cli, old_cli):
    record = folder / "old"
    evidence = {}
    for key, missing in (("truncated", False), ("missing", True)):
        damaged = folder / key
        shutil.copytree(record, damaged)
        if missing:
            (damaged / "waves/1.json").unlink()
        else:
            tail = damaged / "waves/2.json"
            with tail.open("r+b") as f:
                f.truncate(tail.stat().st_size - 1)
        prefix = 0 if missing else read(damaged / "waves/1.index.json")["last"]
        check(0 <= prefix < read(record / "manifest.json")["S"], "截尾前缀超出已提交范围")
        for name, exe in (("candidate", cli), ("previous", old_cli)):
            label = key + "-" + name
            reported = _cli(folder, label + "-recover", exe, "recover", damaged)
            check(reported["D"] == prefix and not reported["resumable"]
                  and reported["scope"] == "verified-prefix", "恢复结果跨过缺块或声称可续跑")
            target = folder / (label + "-output")
            failed = _cli(folder, label, exe, "replay", damaged, "--out", target, status=3)
            issue = failed["diagnostics"][0]
            check(issue["code"] == "record.incomplete" and issue["pointer"] == "/D"
                  and not target.exists(), "损坏记录被判为可完整重放")
        evidence[key] = {"D": prefix, "S": read(record / "manifest.json")["S"],
                         "replay": "record.incomplete", "resumable": False}
    return evidence


def audit(work: Path, cli: Path, old_cli: Path) -> dict:
    """核对原件、旧记录、显式周期副本和回退。调用方提供两个 CLI 及各自的同版工作进程。"""
    original = _hashes(FIXTURES)
    tools = {k: {p.name: digest(p) for p in (exe, exe.with_name("ddea_worker.exe"))}
             for k, exe in (("candidate", cli), ("previous", old_cli))}
    check(tools["previous"] != tools["candidate"], "两组 CLI 与工作进程不能来自同一二进制副本")
    frozen = read(FIXTURES / "expected.json")["cases"]
    report = {"binaries": tools, "inputSha256": original, "cases": {}, "desktop": "另行验证"}
    for case in ("A", "B", "B-implicit50", "C"):
        folder = work / case
        folder.mkdir()
        source = folder / "original.ddec"
        if case == "B-implicit50":
            model = read(FIXTURES / "B.ddec")
            model["experiment"]["samplePeriod"] = 5e-5
            write(source, model)
        else:
            shutil.copyfile(FIXTURES / f"{case}.ddec", source)
        source_hash = digest(source)
        before, old = _run(folder, "old", old_cli, source)
        hashes = _hashes(folder / "old")
        write(folder / "old-files.json", hashes)
        inspection = _inspect(folder, "inspect", cli, source)
        changes = inspection["migration"]["changes"]
        if case in ("A", "B", "B-implicit50"):
            check(any("积分限幅" in msg for msg in changes), "PI 迁移缺少积分限幅变更提示")
        for key, program, replay in (("current", cli, False), ("old-reopened", cli, True)):
            frames, response = _run(folder, key, program, folder / "old" if replay else source, replay)
            _compare(before, frames, key)
            check(response["digest"] == old["digest"]
                  and response["planDigest"] == old["planDigest"] == frozen[case]["planDigest"],
                  f"{case} 的旧计划或模型指纹改变")
        samples = {round(f["time"] * 1e6): f["values"] for f in before}
        for point in frozen[case]["points"]:
            signal = frozen[case]["channel"]
            check(abs(samples[point["timeUs"]][f'Y["{signal}"]'] - point["observed"]) < 1e-12,
                  f"{case} 旧记录与 U0 冻结样本不符")
        result = {"sourceSha256": source_hash, "planDigest": old["planDigest"], "oldRunId": old["runId"],
                  "frames": len(before), "changes": changes, "legacyEngine": "circuit-l1/1"}
        if case.startswith("B"):
            result["copy"] = _copy_b(folder, cli, old_cli, source, before, inspection)
        if case == "C":
            result["recovery"] = _damage(folder, cli, old_cli)
        # 切回原版程序，重开同一输入和旧记录，禁止将新图交给旧程序降级执行。
        restored, _ = _run(folder, "rollback", old_cli, source)
        reopened, _ = _run(folder, "rollback-replay", old_cli, folder / "old", True)
        _compare(before, restored, "回退重开")
        _compare(before, reopened, "回退重放")
        check(digest(source) == source_hash and _hashes(folder / "old") == hashes,
              f"{case} 的原始输入或旧记录发生改变")
        result.update(sourceUnchanged=True, oldRecordUnchanged=True, rollback=True, replayMatch=True)
        report["cases"][case] = result
    check(original == _hashes(FIXTURES), "旧工程或 U0 参考被改写")
    report["ok"] = True
    write(work / "legacy.json", report)
    return report
