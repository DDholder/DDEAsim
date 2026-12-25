"""从仓库白名单提取可离线复算的 PCB 示例，保留上游原件与许可。"""
from __future__ import annotations

from pathlib import Path
import shutil
import sys

SOURCE = Path(__file__).resolve().parent.parent / "tests" / "pcb"
sys.path.insert(0, str(SOURCE))
from offline_demo import DC, Error, check_sources, selected, sha, write


def stage(destination):
    metadata = check_sources()
    original = selected(SOURCE)
    fixtures = {
        "analytical/strip_50mm.json", "offline_demo.py", "离线演示.md",
        "studies/eka-buck.ddec", "studies/eka-buck.md",
        "parasitics/eka-l1.ddec", "parasitics/eka-window.json",
        "thermal/README.md", "thermal/t11.json", "thermal/t19.json",
        *("studies/" + name + ".json" for name in ("t01", "neck", "v02", "v05", "v07", "v09", "v10", *DC)),
        *("coupons/" + name + ".kicad_pcb"
          for name in ("v02_window", "v05_thermal", "v09_four_layer", "v10_loop")),
        *("measurements/" + name for name in ("archive.py", "methods.py", "verify.py", "README.md", "test_verify.py")),
    }
    destination.mkdir(parents=True, exist_ok=False)
    copied = {}
    for name in sorted(fixtures | original.keys()):
        src, dst = SOURCE / name, destination / name
        if not src.resolve().is_relative_to(SOURCE) or src.is_symlink():
            raise Error(f"拒绝外部或链接输入 {name}")
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, dst)
        digest = sha(dst)
        if digest != original.get(name, sha(src)):
            raise Error(f"原件在复制期间已变化 {name}")
        copied[name] = digest
    index = destination / "SHA256SUMS"
    index.write_text("".join(f"{v}  {k}\n" for k, v in original.items()), encoding="utf-8", newline="\n")
    copied[index.name] = sha(index)
    write(destination / "资源摘要.json", {"schemaVersion": 1, "source": metadata, "files": copied})
    print(f"已核对并复制 {len(copied)} 个 PCB 演示文件。")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("请指定新建的 PCB 演示资料目录。")
    try:
        stage(Path(sys.argv[1]))
    except FileExistsError:
        sys.exit("PCB 演示资料目录已存在，请使用新目录构建。")
    except Error as exc:
        sys.exit(f"PCB 演示资料校验失败。{exc}")
    except (OSError, ValueError, KeyError) as exc:
        sys.exit(f"PCB 演示资料读取失败，请核对 {getattr(exc, 'filename', None) or '源文件'}。")
