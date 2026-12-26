"""从冻结的 EKA 主板提取封装位置和模型变换。只读取板内引用，不访问模型文件。"""
import hashlib
import json
import math
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "tests/pcb"
BOARD = DATA / "EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb"
OUTPUT = ROOT / "ui/packages/pcb/src/ekaPlacements.ts"
TOKEN = re.compile(r'\s+|;[^\n]*|[()]|"(?:[^"\\]|\\.)*"|[^\s();"]+')


class Invalid(ValueError):
    """原板数据不符合 EKA 板文件约定。"""


def board_items(source):
    """逐个处理主板直接子节点，忽略焊盘、属性等下级节点中的同名字段。"""
    stack = []
    pos = 0
    done = False
    while pos < len(source):
        match = TOKEN.match(source, pos)
        if not match:
            raise Invalid(f"板文件字符 {pos} 的字符串未闭合")
        token = match.group()
        pos = match.end()
        if token[0].isspace() or token.startswith(";"):
            continue
        if token == "(" and not done:
            stack.append([])
        elif not stack:
            raise Invalid(f"板文件字符 {pos} 的根节点或括号无效")
        elif token == ")":
            node = stack.pop()
            if not stack:
                if node != ["kicad_pcb"]:
                    raise Invalid("输入必须是 KiCad 原板")
                done = True
            elif len(stack) == 1:
                if node and (node[0] == "footprint" or node[0].startswith("gr_")):
                    yield node
            else:
                stack[-1].append(node)
        else:
            # 板上的多行丝印字符串含未转义的制表符。
            stack[-1].append(json.loads(token, strict=False) if token.startswith('"') else token)
    if stack or not done:
        raise Invalid("KiCad 板文件为空或括号未闭合")


def children(node, key):
    return [item for item in node if isinstance(item, list) and item and item[0] == key]


def field(node, key, default=None):
    entries = children(node, key)
    if not entries and default is not None:
        return default
    if len(entries) != 1:
        raise Invalid(f"字段 {key} 缺失或重复")
    return entries[0][1:]


def numbers(values):
    result = [float(v) for v in values]
    if not all(math.isfinite(v) for v in result):
        raise Invalid("坐标或变换中出现非有限数值")
    return [int(v) if v.is_integer() else v for v in result]


def model(node):
    # 去掉 KiCad 库环境变量，模型目录仍使用原始库名和文件名。
    path = re.sub(r"^\$\{[A-Za-z_]\w*\}/", "", node[1].replace("\\", "/"))
    if ":" in path or "$" in path or any(p in ("", ".", "..") for p in path.split("/")):
        raise Invalid(f"模型不是库内相对路径 {path}")
    record = {"path": path}
    for key, base in (("offset", 0), ("scale", 1), ("rotate", 0)):
        vec = field(field(node, key, [["xyz", base, base, base]]), "xyz")
        if len(vec) != 3:
            raise Invalid(f"模型 {path} 的 {key} 需要三维坐标")
        record[key] = numbers(vec)
    return record


def placement(node):
    props = {entry[1]: entry[2] for entry in children(node, "property")}
    at = numbers(field(node, "at"))
    (layer,) = field(node, "layer")
    if len(at) not in (2, 3) or layer not in ("F.Cu", "B.Cu"):
        raise Invalid(f"封装 {node[1]} 的坐标或板面无效")
    return {
        "ref": props["Reference"], "name": node[1], "value": props["Value"],
        "x": at[0], "y": at[1], "angle": at[2] if len(at) == 3 else 0,
        "back": layer == "B.Cu", "models": [model(m) for m in children(node, "model")],
    }


def coord(value, digits=6):
    n = round(value, digits)
    return int(n) if n == int(n) else n


def transform(part):
    if part is None:
        return lambda xy: numbers(xy)
    theta = math.radians(part["angle"])
    c, s = math.cos(theta), math.sin(theta)

    def to_board(xy):
        # KiCad 的 Y 轴朝下，正角为逆时针。背面封装在板文件中已翻转局部几何。
        x, y = numbers(xy)
        return [coord(part["x"] + c * x + s * y), coord(part["y"] - s * x + c * y)]

    return to_board


def legend(node, to_board):
    at = field(node, "at")
    x, y = to_board(at[:2])
    angle = numbers(at[2:3] or [0])[0]
    # KiCad 9 保存封装内文字的局部位置和绝对角度。仅随封装保持正向的文字折回半圈。
    if node[0] != "gr_text" and field(node, "unlocked", ["no"]) != ["yes"]:
        angle %= 180
        if angle > 90:
            angle -= 180
    effects = field(node, "effects")
    font = field(effects, "font")
    sx, sy = numbers(field(font, "size"))
    if sx != sy:
        raise Invalid("当前丝印清单只支持等宽高字形")
    justify = field(effects, "justify", [])
    return {
        "text": node[1] if node[0] == "gr_text" else node[2],
        "x": x, "y": y, "angle": angle, "size": sy,
        "width": numbers(field(font, "thickness"))[0], "mirror": "mirror" in justify,
        "align": next((j for j in justify if j in ("left", "right")), "center"),
        "valign": next((j for j in justify if j in ("top", "bottom")), "middle"),
    }


def add_silk(layers, node, to_board):
    tag = node[0]
    if tag != "property" and not tag.startswith(("fp_", "gr_")):
        return
    side = {"F.SilkS": "front", "B.SilkS": "back"}.get(field(node, "layer", [""])[0])
    if not side or field(node, "hide", ["no"]) == ["yes"]:
        return
    out = layers[side]
    if tag in ("property", "gr_text", "fp_text"):
        out["texts"].append(legend(node, to_board))
        return
    width = numbers(field(field(node, "stroke"), "width"))[0]
    kind = tag[3:]
    if kind == "poly":
        if field(node, "fill") != ["yes"]:
            raise Invalid("存在未填充的丝印多边形")
        # 标志的轮廓精确到 1 µm，保留孔洞、回绕边及顶点顺序。
        pts = [coord(v, 3) for xy in field(node, "pts") for v in to_board(xy[1:])]
        out["polys"].append({"points": pts, "width": width})
    elif kind == "circle":
        if field(node, "fill") != ["no"]:
            raise Invalid("存在实心丝印圆")
        center = to_board(field(node, "center"))
        r = math.dist(center, to_board(field(node, "end")))
        out["circles"].append([*center, coord(r), width])
    elif kind == "rect":
        if field(node, "fill") != ["no"]:
            raise Invalid("存在实心丝印矩形")
        x1, y1 = field(node, "start")
        x2, y2 = field(node, "end")
        corners = list(map(to_board, ([x1, y1], [x2, y1], [x2, y2], [x1, y2])))
        for a, b in zip(corners, corners[1:] + corners[:1]):
            out["lines"].append([*a, *b, width])
    elif kind in ("line", "arc"):
        keys = ("start", "mid", "end") if kind == "arc" else ("start", "end")
        out[kind + "s"].append([v for key in keys for v in to_board(field(node, key))] + [width])
    else:
        raise Invalid(f"未识别的丝印实体 {tag}")


def extract(source):
    parts = []
    layers = {side: {k: [] for k in ("lines", "arcs", "circles", "polys", "texts")}
              for side in ("front", "back")}
    for node in board_items(source):
        if node[0] == "footprint":
            part = placement(node)
            parts.append(part)
            to_board = transform(part)
            for item in node:
                if isinstance(item, list) and item:
                    add_silk(layers, item, to_board)
        else:
            add_silk(layers, node, transform(None))
    if not parts:
        raise Invalid("原板没有封装")
    return parts, layers


SILK_HEADER = """// 丝印使用全局板坐标。弧由起点、经过点与终点确定。多边形交替记录 x 与 y。
export type EkaSilkLayer = {
  lines: [x1:number,y1:number,x2:number,y2:number,width:number][];
  arcs: [x1:number,y1:number,xMid:number,yMid:number,x2:number,y2:number,width:number][];
  circles: [cx:number,cy:number,r:number,width:number][];
  polys: {points:number[];width:number}[];
  texts: {text:string;x:number;y:number;angle:number;size:number;width:number;mirror:boolean;
          align:'left'|'center'|'right';valign:'top'|'middle'|'bottom'}[];
};

export const ekaSilk: {front:EkaSilkLayer;back:EkaSilkLayer} = {"""


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def generate():
    raw = BOARD.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    catalog = (DATA / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    if f"{digest}  {BOARD.relative_to(DATA).as_posix()}" not in catalog:
        raise Invalid("主板摘要与冻结资料清单不符")
    # 原板的标志和安装孔会重复使用占位符位号。保留原顺序并逐实例输出。
    parts, layers = extract(raw.decode("utf-8-sig"))
    lines = [
        "// 由 tools/pcb_3d_placements.py 从 EKA 原板生成。坐标及偏移为 mm，角度为 °。",
        "export const ekaPlacements = {",
        f"  boardSha256: '{digest}',",
        "  parts: [",
    ]
    for part in parts:
        lines.append("    " + compact(part) + ",")
    lines.extend(["  ],", "};", "", SILK_HEADER])
    for side, items in layers.items():
        lines.append(f"  {side}: {{")
        for kind, shapes in items.items():
            lines.append(f"    {kind}: [")
            for row in shapes:
                lines.append("      " + compact(row) + ",")
            lines.append("    ],")
        lines.append("  },")
    lines.extend(["};", ""])
    return "\n".join(lines), parts, layers


def main(args):
    if args not in ([], ["--check"]):
        sys.exit("用法为 python -B -X utf8 tools/pcb_3d_placements.py [--check]")
    try:
        generated, parts, layers = generate()
        if args:
            if not OUTPUT.is_file() or OUTPUT.read_text(encoding="utf-8") != generated:
                sys.exit("封装清单缺失或与原板不一致，请重新执行生成命令。")
        else:
            OUTPUT.write_text(generated, encoding="utf-8", newline="\n")
        models = [m["path"] for p in parts for m in p["models"]]
        print(f"已核对 {len(parts)} 个封装，{len(models)} 个模型引用，{len(set(models))} 种模型路径。")
        for key, title in (("front", "正面"), ("back", "背面")):
            layer = layers[key]
            print(f"{title}丝印含 {len(layer['lines'])} 根线、{len(layer['arcs'])} 段弧、"
                  f"{len(layer['circles'])} 个圆、{len(layer['polys'])} 个填充面和 {len(layer['texts'])} 段文字。")
    except OSError as error:
        sys.exit(f"无法读写板文件、摘要或清单，请检查文件路径及权限。系统错误 {error.errno}。")
    except Invalid as error:
        sys.exit(f"无法提取 EKA 封装和丝印。{error}")
    except (ValueError, TypeError, KeyError, IndexError):
        sys.exit("无法提取 EKA 封装和丝印，请检查 KiCad 字段、字符编码和数值。")


if __name__ == "__main__":
    main(sys.argv[1:])
