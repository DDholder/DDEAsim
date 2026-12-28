"""控制联合验收共用的证据目录、输入指纹及子进程日志。"""

import hashlib
import json
import os
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[1]


def check(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def read(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write(path, value):
    path.write_text(json.dumps(value, indent=2, ensure_ascii=False, allow_nan=False) + "\n",
                    encoding="utf-8")


def invoke(out, name, *args, cwd=ROOT, env=None, expected=0, timeout=300):
    """无论命令是否通过都保留原始输出和退出状态，避免只存最终布尔值。"""
    argv = [os.fspath(a) for a in args]
    output = out / (name + ".out")
    error = out / (name + ".err")
    info = {"command": argv, "cwd": str(cwd), "expected": expected, "exit": None,
            "stdout": output.name, "stderr": error.name}
    try:
        with output.open("xb") as stdout, error.open("xb") as stderr:
            result = subprocess.run(argv, cwd=cwd, stdout=stdout, stderr=stderr,
                                    env=env, timeout=timeout, check=False)
            info["exit"] = result.returncode
    finally:
        write(out / (name + ".command.json"), info)
    check(result.returncode == expected,
          f"{name} 退出码为 {result.returncode}，期望 {expected}，请检查 {error} 和 {output}")
    return output
