"""针对冻结的 EKA 样板，离线复核模型目录和散列。可选核对 KiCad 原件和编译后的 GLB。"""

import argparse
import base64
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import math
from pathlib import Path
import re
from urllib.parse import quote
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[2]
BOARD = ROOT.parent / "EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb"
UPSTREAM = "https://gitlab.com/kicad/libraries/kicad-packages3D"
REVISIONS = {
    "6": {"tag": "6.0.11", "commit": "417c4ea884a0d1501061f511730604890bbb0a35"},
    "9": {"tag": "9.0.5", "commit": "8d4d448a87af2e1faa832284e17fc0d40aac489c"},
    "step": {"commit": "66be7f6b0b52a8040093d67767ea82512ebe2c10"},
}
XTAL = "Crystal.3dshapes/Crystal_SMD_2016-4Pin_2.0x1.6mm.step"
FUSE = "Fuse.3dshapes/Fuseholder_Clip-5x20mm_Keystone_3517_Inline_P23.11x6.76mm_D1.70mm_Horizontal.wrl"
MANIFEST = ROOT / "manifest.json"


def require(ok, hint):
    if not ok:
        raise ValueError(hint)


def digest(data):
    return {"bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}


def original(root_key, path, local=None):
    data = (ROOT / (local or path)).read_bytes()
    return {
        "path": local or path,
        "version": root_key,
        "url": f"{UPSTREAM}/-/raw/{REVISIONS[root_key]['commit']}/{quote(path)}",
        **digest(data),
    }


def board_models():
    parts = BOARD.read_text(encoding="utf-8").split("\n\t(footprint ")[1:]
    groups = defaultdict(list)
    for part in parts:
        for model in re.findall(r'\(model "([^"]+)"', part):
            ref = re.findall(r'\(property "Reference" "([^"]+)"', part)
            m = re.fullmatch(r'\$\{KICAD([69])_3DMODEL_DIR\}/([\w.-]+\.3dshapes/[\w.,-]+\.wrl)', model)
            require(m and len(ref) == 1, f"引用路径或位号异常 {model}")
            groups[m.groups()].append(ref[0])
    require(len(groups) == 23 and sum(map(len, groups.values())) == 101, "样板模型引用数不一致")
    return groups


def geometry(data):
    s = data.decode("utf-8")
    require(s.startswith("#VRML V2.0 utf8") and not re.search(
        r"\b(?:EXTERNPROTO|Script|Inline|ImageTexture|MovieTexture|AudioClip)\b", s
    ), "模型格式异常或含外部引用")
    points = re.findall(r"\bpoint\s*\[([^\]]+)\]", s)
    indices = re.findall(r"\bcoordIndex\s*\[([^\]]+)\]", s)
    require(0 < len(points) == len(indices) == s.count("IndexedFaceSet"), "三角面片组不完整")
    count, xyz = 0, []
    for vertices, faces in zip(points, indices):
        values = [float(v) * 2.54 for v in vertices.replace(",", " ").split()]
        require(len(values) % 3 == 0 and all(map(math.isfinite, values)), "顶点无效")
        xyz.extend(zip(*[iter(values)] * 3))
        idx = [int(v) for v in faces.replace(",", " ").split()]
        require(len(idx) % 4 == 0 and all(
            v == -1 if j % 4 == 3 else 0 <= v < len(values) // 3 for j, v in enumerate(idx)
        ), "三角面索引越界或分隔符错误")
        count += len(idx) // 4
    require(count > 0, "空模型")
    bounds = [[round(f(col), 6) for col in zip(*xyz)] for f in (min, max)]
    return {"triangles": count, "boundsMm": bounds}


def inventory():
    models, notices, sources = [], set(), []
    for (version, path), refs in sorted(board_models().items()):
        model = {"reference": "${KICAD" + version + "_3DMODEL_DIR}/" + path, "refs": sorted(refs)}
        if path == FUSE:
            require(refs == ["F1"], "保险丝夹位号异常")
            model.update(
                kind="parametric", key="Keystone-3517", script="ui/packages/pcb/scripts/build3d.mjs",
                drawing="https://beta.keyelco.com/userAssets/file/M65-fuse-mountinglayout.pdf#page=1",
                product="https://www.keyelco.com/product.cfm/product_id/354",
            )
        else:
            data = (ROOT / path).read_bytes()
            model.update(key=path, **digest(data), **geometry(data))
            if path == XTAL.replace(".step", ".wrl"):
                require(refs == ["Y1"], "晶振位号异常")
                model.update(kind="stepConversion", script="convert_crystal.py", source=XTAL)
                sources.append(original("step", XTAL))
            else:
                model.update(kind="wrl", source=path)
                sources.append(original(version, path))
                credit = str(Path(path).parent) + "/CREDITS.md"
                if not path.startswith("TerminalBlock_Phoenix."):
                    notices.add((version, credit))
        models.append(model)
    paths = {m["key"] for m in models if m["kind"] != "parametric"}
    require(paths == {p.relative_to(ROOT).as_posix() for p in ROOT.rglob("*.wrl")}, "模型缺失或存在额外 WRL")
    for version, path in sorted(notices):
        sources.append(original(version, path, f"credits/{version}/{path}"))
    for name in ("CREDITS.md", "LICENSE.md"):
        for key in REVISIONS:
            sources.append(original(key, name))
    return {
        "board": {"path": BOARD.relative_to(REPO).as_posix(), **digest(BOARD.read_bytes())},
        "kicadLicense": "CC-BY-SA-4.0", "licenseFile": "LICENSE.md",
        "versions": REVISIONS, "mmPerWrlUnit": 2.54,
        "models": models, "originals": sources,
    }


def compare_online(item):
    commit = REVISIONS[item["version"]]["commit"]
    path = item["path"]
    if path.startswith("credits/"):
        path = path.split("/", 2)[2]
    endpoint = "https://gitlab.com/api/v4/projects/21604637/repository/files/"
    with urlopen(endpoint + quote(path, safe="") + "?ref=" + commit, timeout=40) as response:
        meta = json.loads(response.read(4_000_000))
    require(meta["file_path"] == path and meta["commit_id"] == commit, f"上游路径或版本不符 {path}")
    data = base64.b64decode(meta["content"], validate=True)
    require(meta["content_sha256"] == item["sha256"] and meta["size"] == item["bytes"]
            and data == (ROOT / item["path"]).read_bytes(), f"上游内容不一致 {path}")


def verify_glb(models):
    content = (REPO / "ui/packages/pcb/src/ekaModels.glb").read_bytes()
    require(content[:4] == b"glTF" and content[16:20] == b"JSON", "GLB 文件头无效")
    scene = json.loads(content[20:20 + int.from_bytes(content[12:16], "little")])
    meshes = [node["extras"] for node in scene["nodes"] if "mesh" in node]
    for item in models:
        matches = [m for m in meshes if m["key"] == item["key"]]
        require(len(matches) == 1 and matches[0]["triangles"] > 0 and
                matches[0].get("digest") == item.get("sha256"), "GLB 未匹配模型 " + item["key"])


def main():
    p = argparse.ArgumentParser(description=__doc__, add_help=False)
    p.add_argument("--online", action="store_true", help="逐个比对 KiCad 官方指定提交")
    p.add_argument("--glb", action="store_true", help="核对 GLB 内的模型键与摘要")
    args = p.parse_args()
    result = inventory()
    require(json.loads(MANIFEST.read_text(encoding="utf-8")) == result, "清单与原件或板文件不符")
    if args.online:
        with ThreadPoolExecutor(max_workers=4) as pool:
            list(pool.map(compare_online, result["originals"]))
        print("上游提交、路径、字节和 SHA-256 一致")
    if args.glb:
        verify_glb(result["models"])
        print("GLB 已覆盖板文件全部模型引用，WRL 输入摘要一致")
    totals = Counter()
    for m in result["models"]:
        totals[m["kind"]] += len(m["refs"])
    print(f"共 {len(result['models'])} 种，WRL 原件 {totals['wrl']} 个实例，"
          f"STEP 转换 {totals['stepConversion']} 个，尺寸建模 {totals['parametric']} 个")


if __name__ == "__main__":
    main()
