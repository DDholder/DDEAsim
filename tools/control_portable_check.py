"""UC32 离线便携包核查。只用 Python 标准库，不读源码目录，不构建或安装程序。"""

import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile


NAME = "DDEAsim-win-x64"
TOOLS = ("ddea.exe", "ddea_worker.exe", "ddea_spice.exe", "ddea_diff.exe", "ddea_llc.exe",
         "ddea_cblock_runner.exe", "ddea_g1_firmware.dll")
INPUTS = ("m2.ddec", "m2-control.ddea", "controller.ddea", "buck-model.json")
FORBIDDEN = {"ngspice.dll", "libomp140.x86_64.dll", "csd18543q3a.lib", "input.cir"}


def check(ok, message):
    if not ok:
        raise ValueError(message)


def read(path):
    return json.loads(path.read_bytes())


def write(path, obj):
    with path.open("x", encoding="utf-8") as f:
        json.dump(obj, f, ensure_ascii=False, indent=2, allow_nan=False)
        f.write("\n")


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def tree(root):
    return {p.relative_to(root).as_posix(): sha(p) for p in sorted(root.rglob("*")) if p.is_file()}


def extract(archive, target, expected):
    check(re.fullmatch("[0-9a-fA-F]{64}", expected), "请提供发布方给出的完整 SHA-256。")
    with archive.open("rb") as f:
        check(hashlib.file_digest(f, "sha256").hexdigest() == expected.lower(),
              "ZIP 与指定 SHA-256 不同，拒绝解压和启动。")
        f.seek(0)
        with zipfile.ZipFile(f) as z:
            entries, names = [], set()
            for item in z.infolist():
                name = item.filename.replace("\\", "/")
                parts = name.removesuffix("/").split("/")
                check(parts[0] == NAME and name.casefold().rstrip("/") not in names
                      and item.orig_filename == item.filename, f"重复或异目录条目 {name}")
                names.add(name.casefold().rstrip("/"))
                for part in parts:
                    check(part not in ("", ".", "..") and not part.endswith((" ", "."))
                          and not re.search(r'[<>:"|?*\x00-\x1f]', part)
                          and not re.fullmatch(r"(con|prn|aux|nul|com[1-9¹²³]|lpt[1-9¹²³])",
                                               part.split(".")[0].rstrip().casefold()),
                          f"ZIP 包含非普通 Windows 路径 {name}")
                check(stat.S_IFMT(item.external_attr >> 16) in (0, stat.S_IFREG, stat.S_IFDIR)
                      and not item.flag_bits & 1, f"不接受加密、链接或特殊文件 {name}")
                check(".ddea_runs" not in (p.casefold() for p in parts)
                      and parts[-1].casefold() not in FORBIDDEN, f"包含本地记录、网表或外部依赖 {name}")
                path = target.joinpath(*parts)
                check(path.resolve().is_relative_to(target.resolve()), f"ZIP 条目越界 {name}")
                entries.append((item, path, name.endswith("/")))
            check(sum(x.file_size for x, _, _ in entries) <= shutil.disk_usage(target).free,
                  "临时目录空间不足，无法解压。")
            for item, path, directory in entries:
                if directory:
                    path.mkdir(parents=True, exist_ok=True)
                    continue
                path.parent.mkdir(parents=True, exist_ok=True)
                # 读到末尾会校验每个文件的 ZIP CRC。仅以新普通文件落盘。
                with z.open(item) as src, path.open("xb") as sink:
                    shutil.copyfileobj(src, sink)
                check(path.stat().st_size == item.file_size, f"{item.filename} 解压长度不符")
    return target / NAME


def layout(base):
    info = read(base / "bundle.json")
    check(info["name"] == "DDEAsim" and info["mode"] == "circuit"
          and info["peerUnavailable"] is False and info["standalone"] is False,
          "便携包不是可切换双入口的统一工作台。")
    check([f.name for f in base.glob("*.exe")] == ["DDEAsim.exe"] and not list(base.glob("*.cmd")),
          "根目录应只有 DDEAsim.exe 一个桌面入口。")
    for binary in [base / "DDEAsim.exe", *(base / "runtime" / tool for tool in TOOLS)]:
        with binary.open("rb") as src:
            check(src.read(2) == b"MZ", f"{binary.name} 缺少 Windows 可执行文件头")
            src.seek(60)
            src.seek(int.from_bytes(src.read(4), "little"))
            check(src.read(6) == b"PE\0\0\x64\x86", f"{binary.name} 不是 Windows x64 程序")
    for name in ("ui/index.html", "使用说明.txt", "THIRD_PARTY_LICENSES.md", "licenses.json",
                 "fixtures/unified/joint/m3.ddec", "fixtures/unified/joint/dual.ddec",
                 "fixtures/unified/independent/second-order.ddea", "fixtures/unified/continuous/rc-pi.ddec"):
        check((base / name).is_file() and (base / name).stat().st_size, f"缺少包内文件 {name}")
    check(any((base / "ui/assets").glob("*.js")), "缺少工作台脚本。")
    tc = read(base / "toolchain/toolchain.json")
    for key in ("clangPath", "lldbPath", "msvcClPath"):
        if tc.get(key):
            path = Path(tc[key])
            check(not path.anchor and (base / path).resolve().is_relative_to(base.resolve())
                  and (base / path).is_file(), f"工具链引用包外路径或文件缺失 {key}")
    return {"mode": info["mode"], "toolchainBundled": tc["bundled"]}


def launch(out, cwd, env, label, exe, *args, expected=0):
    argv = [os.fspath(p) for p in (exe, *args)]
    with (out / f"{label}.out").open("xb") as stdout, (out / f"{label}.err").open("xb") as stderr:
        status = subprocess.run(argv, cwd=cwd, env=env, timeout=120, stdin=subprocess.DEVNULL,
                                stdout=stdout, stderr=stderr, check=False).returncode
    write(out / f"{label}.command.json", {"command": argv, "cwd": str(cwd), "exit": status})
    check(status == expected, f"{label} 退出码 {status}，期望 {expected}。请查看同名 .out 和 .err 文件。")


def record(folder, result):
    manifest = read(folder / "manifest.json")
    check(result["simulated"] and manifest["simulated"] and manifest["engine"] == "circuit-l1/1"
          and manifest["executor"] == "worker" and manifest["worker"]["pid"] > 0
          and manifest["recordComplete"] and manifest["status"] == "completed"
          and result["D"] == result["S"] == manifest["D"] == manifest["S"] == 2001
          and manifest["worker"]["planDigest"] == result["planDigest"]
          and read(folder / "snapshot/input.json")["digest"] == result["digest"] == manifest["digest"],
          f"{folder.name} 工作进程、快照、计划或记录完成状态错误")
    count, events, signature = 0, Counter(), hashlib.sha256()
    waves = folder / "waves"
    with (folder / "events.jsonl").open("rb") as stream:
        for n in range(1, 1 + len(list(waves.glob("*.index.json")))):
            index = read(waves / f"{n}.index.json")
            block = (waves / f"{n}.json").read_bytes()
            check(index["first"] == count + 1 and index["waveBytes"] == len(block), "波形块不连续")
            for frame in json.loads(block)["frames"]:
                count += 1
                check(frame["s"] == count and abs(frame["time"] - (count - 1) * 1e-5) < 1e-15
                      and (count != 1 or frame["planDigest"] == result["planDigest"]),
                      f"第 {count} 帧的序号、时间或计划不符")
                signature.update(json.dumps(frame, sort_keys=True, allow_nan=False).encode())
                for i, event in enumerate(frame["events"]):
                    expected = dict(event, s=count, time=frame["time"], eventIndex=i,
                                    microstep=event.get("microstep", 0))
                    check(json.loads(stream.readline()) == expected, f"第 {count} 帧的事件索引 {i} 不符")
                    events[event["source"]] += 1
            check(index["last"] == count, "波形块结尾不一致")
        check(not stream.read(1), "事件文件存在多余记录。")
    check(count == 2001 and events["gate.duty"] == 4000
          and all(events[k] == 2000 for k in ("control.sample", "controller.out", "pwm.load", "isr.write")),
          "M2 控制提交、寄存器或真实门极数量不符。")
    return {"frames": count, "framesSha256": signature.hexdigest(), "events": dict(events),
            "planDigest": result["planDigest"], "digest": result["digest"]}


def exercise(out, base, cwd, env, inputs, report):
    def cli(label, *args, expected=0):
        launch(out, cwd, env, label, base / "runtime/ddea.exe", *args, expected=expected)
        reply = read(out / f"{label}.out")
        check(reply["ok"] == (expected == 0), f"{label} 返回状态错误")
        return reply

    for label, name in (("circuit", "m2.ddec"), ("control", "m2-control.ddea")):
        source = inputs / name
        preview = cli(label + "-inspect", "compile", source, "--target", "control", "--explain")
        plan = cli(label + "-compile", "compile", source, "--target", "L1", "--explain")
        check(preview["plan"]["mode"] == "unified" and preview["migration"]["readOnly"]
              and plan["controlPlan"]["digest"] == preview["planDigest"], "控制检查与 L1 编译结果不同")
        dest = out / label
        result = cli(label + "-run", "run", source, "--out", dest)
        actual = record(dest, result)
        check(actual["planDigest"] == plan["planDigest"], "L1 计划与实际作业不一致。")
        again = out / (label + "-replay")
        repeated = cli(label + "-repeat", "replay", dest, "--out", again)
        check(repeated["match"] and record(again, repeated) == actual, f"{name} 完整重放失败")
        actual["controlPlanDigest"] = preview["planDigest"]
        report[label] = actual
    check(report["circuit"] == report["control"], "双入口的快照、计划、事件或完整帧摘要不同。")
    damaged = out / "damaged"
    shutil.copytree(out / "circuit", damaged)
    waves = damaged / "waves"
    block = len(list(waves.glob("*.index.json")))
    prefix = read(waves / f"{block}.index.json")["first"] - 1
    tail = waves / f"{block}.json"
    with tail.open("r+b") as f:
        f.truncate(tail.stat().st_size - 1)
    recovery = cli("recover", "recover", damaged)
    reject = cli("reject", "replay", damaged, "--out", out / "invalid", expected=3)
    check(0 < prefix < 2001 and recovery["D"] == prefix and not recovery["resumable"]
          and reject["diagnostics"][0]["code"] == "record.incomplete" and not (out / "invalid").exists(),
          "损坏记录未停在最后一个完整块，或被误判为可完整重放。")
    report["recovery"] = {"D": prefix, "S": 2001, "replay": "record.incomplete", "resumable": False}


def smoke(out, base, cwd, env, inputs):
    result = {}
    for mode, name in (("circuit", "m2.ddec"), ("control", "m2-control.ddea")):
        path = inputs / name
        dest = out / f"smoke-{mode}.json"
        launch(out, cwd, env, "smoke-" + mode, base / "DDEAsim.exe", "--smoke",
               "--smoke-timeout-ms", "60000", "--smoke-report", dest, "--project", path)
        data = read(dest)
        check(data["ok"] and data["a3Rendered"] and data["surfaceMode"] == data["mode"] == mode
              and not data.get("peerUnavailable") and Path(data["uiDir"]).samefile(base / "ui")
              and Path(data["projectPath"]).samefile(path) and data["projectId"] == read(path)["projectId"]
              and not Path(data["userDataDir"]).exists(), f"{name} 桌面首屏或临时用户目录检查失败")
        result[mode] = {"projectId": data["projectId"], "elapsedMs": data["elapsedMs"]}
    return result


def audit(archive, expected, out, gui=True):
    archive, out = Path(archive).resolve(), Path(out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    check(not any(out.iterdir()), "证据目录必须为空，请指定新目录。")
    report = {"format": "ddea.uc32/1", "ok": False, "archive": archive.name,
              "sha256Expected": expected.lower(), "startedUtc": datetime.now(timezone.utc).isoformat(),
              "platform": platform.platform(), "machine": platform.machine(), "python": platform.python_version(),
              "gui": "待检查" if gui else "未执行", "cleanMachine": "待外部人员确认", "manual": "待人工验收"}
    try:
        report["sha256"] = sha(archive)
        with tempfile.TemporaryDirectory(prefix="unpack-", dir=out) as tmp:
            temp = Path(tmp)
            base = extract(archive, temp, expected)
            report["layout"] = layout(base)
            contents = tree(base)
            write(out / "files.json", contents)
            check(sys.platform == "win32" and platform.machine().lower() in ("amd64", "x86_64"),
                  "运行阶段需要 Windows x64。")
            inputs, cwd, scratch = out / "inputs", temp / "work", temp / "temp"
            for directory in (inputs, cwd, scratch):
                directory.mkdir()
            for name in INPUTS:
                shutil.copyfile(base / "fixtures/unified/joint" / name, inputs / name)
            originals = tree(inputs)
            env = {k: v for k, v in os.environ.items()
                   if not k.upper().startswith(("DDEA", "WEBVIEW2_", "CARGO_", "RUST", "NODE_"))}
            system = Path(env["SystemRoot"] if "SystemRoot" in env else env["SYSTEMROOT"])
            env.update(PATH=os.pathsep.join((str(system / "System32"), str(system))),
                       TEMP=str(scratch), TMP=str(scratch))
            exercise(out, base, cwd, env, inputs, report)
            if gui:
                report["gui"] = smoke(out, base, cwd, env, inputs)
            check(contents == tree(base) and originals == tree(inputs), "运行改变了解压程序或输入。")
        check(sha(archive) == report["sha256"], "验收期间 ZIP 已变化。")
        report["ok"] = True
        return report
    except Exception as exc:
        report["error"] = str(exc)
        raise
    finally:
        write(out / "report.json", report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="发布的 DDEAsim Windows x64 ZIP")
    parser.add_argument("--sha256", required=True, help="发布方独立提供的 ZIP 摘要")
    parser.add_argument("--out", required=True, type=Path, help="本次独占的空证据目录")
    parser.add_argument("--cli-only", action="store_true", help="只验命令行，桌面首屏标为未执行")
    args = parser.parse_args()
    try:
        audit(args.archive, args.sha256, args.out, not args.cli_only)
    except Exception as exc:
        print(f"离线检查失败。{exc}", file=sys.stderr)
        return 1
    print(f"本次自动检查通过。外部环境及人工项目仍待确认。证据位于 {args.out.resolve()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
