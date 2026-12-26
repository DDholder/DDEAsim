"""打包时收集 EKA 三维资料，发行包内可用 Python 标准库离线复核。"""
from __future__ import annotations

import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent
INDEX = "delivery.json"
BOARD = "EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb"
EXTRAS = {"README.md", "manifest.json", "convert_crystal.py", "build3d.mjs", "three/LICENSE", "verify.py"}
# 只接收模型清单许可的一级库文件和对应归属文件，不遍历复制本地库或 node_modules。
PATH_RULE = re.compile(
    r"(?:(?:credits/(?:6|9)/[A-Za-z0-9_.-]+\.3dshapes/)?CREDITS\.md|LICENSE\.md|"
    r"[A-Za-z0-9_.-]+\.3dshapes/[A-Za-z0-9_,.-]+\.(?:wrl|step))"
)


class Invalid(ValueError):
    """三维资料与指定版本不一致。"""


def require(condition, message):
    if not condition:
        raise Invalid(message)


def read(path):
    require(path.is_file() and not path.is_symlink(), f"文件缺失或为链接 {path.name}")
    return path.read_bytes()


def document(path):
    return json.loads(read(path))


def stamp(data):
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def checked(root, name):
    path = root / name
    require(path.resolve().is_relative_to(root.resolve()), f"文件位于模型目录外 {name}")
    return read(path)


def inventory(manifest):
    require(manifest["kicadLicense"] == "CC-BY-SA-4.0" and manifest["licenseFile"] == "LICENSE.md"
            and manifest["mmPerWrlUnit"] == 2.54, "模型许可或单位与源清单不符")
    files = {}
    for item in manifest["originals"] + [m for m in manifest["models"] if m["kind"] != "parametric"]:
        path = item["path"] if "path" in item else item["key"]
        require(PATH_RULE.fullmatch(path), f"清单含非模型或非归属文件 {path}")
        meta = {k: item[k] for k in ("sha256", "bytes")}
        require(path not in files or files[path] == meta, f"不同版本的同名原件内容冲突 {path}")
        files[path] = meta
    require({"CREDITS.md", "LICENSE.md"} <= files.keys() and len(manifest["models"]) == 23
            and sum(len(m["refs"]) for m in manifest["models"]) == 101
            and sum(k.endswith(".step") for k in files) == 1
            and sum(k.endswith(".wrl") for k in files) == 22, "冻结样板的模型数量或归属条目不完整")
    return files


def geometry(data, manifest):
    require(len(data) > 28 and struct.unpack_from("<4sII", data) == (b"glTF", 2, len(data))
            and data[16:20] == b"JSON", "GLB 文件头无效")
    pos = 20 + int.from_bytes(data[12:16], "little")
    require(pos % 4 == 0 and pos + 8 < len(data) and data[pos + 4:pos + 8] == b"BIN\0"
            and int.from_bytes(data[pos:pos + 4], "little") == len(data) - pos - 8,
            "GLB 网格分块缺失或长度不符")
    scene = json.loads(data[20:pos])
    require(len(scene["buffers"]) == 1 and "uri" not in scene["buffers"][0]
            and not scene.get("images") and 0 <= len(data) - pos - 8 - scene["buffers"][0]["byteLength"] < 4,
            "GLB 含外部依赖或缓冲区长度不符")
    models = {m["key"]: m.get("sha256") for m in manifest["models"]}
    models["DFN5x6-8L"] = None
    found = {}
    for node in scene["nodes"]:
        if "mesh" not in node:
            continue
        extra = node["extras"]
        key = extra["key"]
        require(key in models and key not in found and extra.get("digest") == models[key],
                f"GLB 网格名称重复、源摘要不符或存在未登记模型 {key}")
        indices = 0
        for part in scene["meshes"][node["mesh"]]["primitives"]:
            require(part.get("mode", 4) == 4 and "POSITION" in part["attributes"], f"模型没有三角面 {key}")
            indices += scene["accessors"][part["indices"]]["count"]
        require(indices == extra["triangles"] * 3 > 0, f"模型三角面数量异常 {key}")
        found[key] = extra["triangles"]
    require(found.keys() == models.keys() and len(scene["meshes"]) == len(models), "GLB 模型覆盖不完整")
    return found


def glb(bundle):
    candidates = list((bundle / "ui").rglob("ekaModels-*.glb"))
    require(len(candidates) == 1, "前端应包含唯一一份 Vite 生成的 ekaModels-*.glb，请核对工作台构建产物")
    path = candidates[0]
    require(path.resolve().is_relative_to((bundle / "ui").resolve()), "界面模型路径越界")
    return {"path": path.relative_to(bundle).as_posix(), **stamp(read(path))}


def stage(repo, bundle):
    source = repo / "tests/pcb/models3d"
    pcb = repo / "ui/packages/pcb"
    # 原件核验由源工程的工具负责。无联网参数，转换脚本只作为可追溯资料分发。
    status = subprocess.run([sys.executable, "-B", "-X", "utf8", source / "verify.py", "--glb"],
                            cwd=repo, timeout=120)
    require(status.returncode == 0, "源工程中的模型、归属或 GLB 未通过核验")
    manifest = document(source / "manifest.json")
    paths = inventory(manifest)
    payload = {name: checked(source, name) for name in paths}
    for name, meta in paths.items():
        require(stamp(payload[name]) == meta, f"原件在复制前发生变化 {name}")
    intro = ("便携包请在解压根目录运行 `python -B -X utf8 models3d/verify.py` 离线核对。"
             "下文编译及源资料复核命令仅供在源码仓库中复现，随包脚本保留原相对路径约定。"
             "Three.js 原许可见 [three/LICENSE](three/LICENSE)。\n\n")
    notes = read(source / "README.md").decode("utf-8").replace(
        "(../EKA-Buck-", "(../fixtures/pcb/EKA-Buck-").replace(
        "(../../../ui/packages/pcb/scripts/build3d.mjs)", "(build3d.mjs)")
    payload.update({
        "README.md": (intro + notes).encode("utf-8"),
        "manifest.json": read(source / "manifest.json"),
        "convert_crystal.py": read(source / "convert_crystal.py"),
        "build3d.mjs": read(pcb / "scripts/build3d.mjs"),
        "three/LICENSE": read(pcb / "node_modules/three/LICENSE"),
        "verify.py": read(Path(__file__)),
    })
    ui = glb(bundle)
    require(stamp(read(pcb / "src/ekaModels.glb")) == {k: ui[k] for k in ("sha256", "bytes")},
            "界面中的 GLB 与仓库冻结模型不同，请重新构建工作台")
    dest = bundle / "models3d"
    dest.mkdir(exist_ok=False)
    for name, data in payload.items():
        path = dest / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    index = {"schemaVersion": 1, "glb": ui, "files": {n: stamp(v) for n, v in sorted(payload.items())}}
    (dest / INDEX).write_text(json.dumps(index, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")
    verify(bundle)


def verify(bundle):
    folder = bundle / "models3d"
    meta = document(folder / INDEX)
    manifest = document(folder / "manifest.json")
    originals = inventory(manifest)
    expected = originals.keys() | EXTRAS
    require(meta["schemaVersion"] == 1 and set(meta["files"]) == expected, "三维交付清单缺件或版本不符")
    actual = {p.relative_to(folder).as_posix() for p in folder.rglob("*") if p.is_file() or p.is_symlink()}
    require(actual == expected | {INDEX}, "三维资料存在非白名单文件或缺少原件")
    for name in sorted(expected):
        digest = stamp(checked(folder, name))
        require(meta["files"][name] == digest and originals.get(name, digest) == digest,
                f"随包模型、脚本或许可被替换 {name}")
    board = stamp(checked(bundle / "fixtures/pcb", BOARD))
    require(manifest["board"] == {"path": "tests/pcb/" + BOARD, **board}, "三维模型与随包 EKA 板不匹配")
    ui = glb(bundle)
    require(meta["glb"] == ui, "随包 GLB 摘要或文件名不匹配")
    shapes = geometry(checked(bundle, ui["path"]), manifest)
    licenses = document(bundle / "licenses.json")
    three = [v for v in licenses["npm"] if v["name"] == "three" and v["scope"] == "runtime"]
    require(len(three) == 1 and three[0]["license"] == "MIT" and three[0]["licensePath"] == "models3d/three/LICENSE"
            and three[0]["licenseSha256"] == meta["files"]["three/LICENSE"]["sha256"],
            "Three.js 的版本声明或 MIT 许可不完整")
    kicad = [v for v in licenses["designs"] if v.get("licensePath") == "models3d/LICENSE.md"]
    require({v["version"] for v in kicad} == {r["commit"] for r in manifest["versions"].values()}
            and all(v["license"] == manifest["kicadLicense"]
                    and v["licenseSha256"] == originals["LICENSE.md"]["sha256"] for v in kicad),
            "KiCad 三维模型的提交或许可与源登记不一致")
    notice = read(bundle / "THIRD_PARTY_LICENSES.md").decode("utf-8")
    require(all(x in notice for x in ("models3d/three/LICENSE", "models3d/LICENSE.md", "models3d/CREDITS.md")),
            "第三方声明缺少三维模型的署名或许可入口")
    print(f"三维资料核对通过。共 {len(expected)} 份原件、衍生文件及脚本，GLB 含 {len(shapes)} 个模型。")


def main(args):
    if not args and HERE.name == "models3d":
        verify(HERE.parent)
    elif len(args) == 2 and args[0] == "--check":
        verify(Path(args[1]).resolve())
    elif len(args) == 2 and args[0] == "--stage" and HERE.name == "packaging":
        stage(HERE.parent, Path(args[1]).resolve())
    else:
        sys.exit("在解压目录中运行 python -B -X utf8 models3d/verify.py，或向打包脚本传入 --check 和便携包目录。")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except Invalid as exc:
        sys.exit(f"三维模型核对失败。{exc}")
    except FileExistsError:
        sys.exit("已存在三维资料目录，请指定新的打包目录。")
    except (OSError, TypeError, ValueError, KeyError, IndexError, struct.error, subprocess.TimeoutExpired):
        sys.exit("无法读取三维模型、清单或许可。请检查样板、工作台构建和安装目录。")
