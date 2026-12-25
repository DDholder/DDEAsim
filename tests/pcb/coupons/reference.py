"""用原始坐标与独立公式核对试片。只读输入，不调用 DDEAsim。"""

import hashlib
import json
import math
import re
import sys
from collections import Counter

from frame import FRAMED, ROOT, framed_bytes

EKA = ROOT.parent / "EKA-Buck-ab8d1e7/KiCad/MCU_PSU/MCU_PSU.kicad_pcb"
OUT = "/Buck Stage 1/OUT"
VIA = "4e12e107-7fbc-4753-b674-5cf1183c57be"
RHO = 1.72e-8


def require(valid, message):
    if not valid:
        raise ValueError(message)


def read_board(path, digest):
    data = path.read_bytes()
    require(hashlib.sha256(data).hexdigest() == digest, f"{path.name} 的摘要不符")
    # 仅提取五块试片和冻结 EKA 上的已知字段，避免依赖被测的导入、几何及求解代码。
    stack = [[]]
    for token in re.findall(r'\(|\)|"(?:[^"\\]|\\.)*"|[^\s()"]+', data.decode()):
        if token == "(":
            stack.append([])
        elif token == ")":
            node = stack.pop()
            stack[-1].append(node)
        else:
            stack[-1].append(token.strip('"'))
    require(len(stack) == 1 and len(stack[0]) == 1, f"{path.name} 括号不匹配")
    return stack[0][0]


def children(obj, tag):
    return [x for x in obj if isinstance(x, list) and x[0] == tag]


def item(obj, tag):
    (node,) = children(obj, tag)
    return node


def xy(obj, tag):
    return [float(v) for v in item(obj, tag)[1:3]]


def centers(board):
    result = {}
    for fp in children(board, "footprint"):
        ref = next(p[2] for p in children(fp, "property") if p[1] == "Reference")
        x, y = xy(fp, "at")
        rot = math.radians(float((item(fp, "at") + [0])[3]))
        for pad in children(fp, "pad"):
            if not children(pad, "net"):
                continue
            a, b = xy(pad, "at")
            result[f"{ref}.{pad[1]}"] = [
                item(pad, "net")[2],
                round(x + a * math.cos(rot) + b * math.sin(rot), 6),
                round(y - a * math.sin(rot) + b * math.cos(rot), 6),
            ]
    return result


def check_eka():
    board = read_board(EKA, "9c8e646190f567f59145975109ab07edf2fc128313b1f4cb57f714d6be2194b0")
    counts = {tag: len(children(board, tag)) for tag in ("footprint", "segment", "arc", "via", "zone")}
    require(list(counts.values()) == [119, 616, 16, 193, 26], "T03 源对象数量不符")
    ports = {name: center for name, center in centers(board).items()
             if name in {"L101.2", "L201.2", "J4.2", "J4.1", "C10.2"}}
    require(ports == {
        "L101.2": [OUT, 155.875, 81.25], "L201.2": [OUT, 155.875, 63],
        "J4.2": [OUT, 173.3, 75.25], "J4.1": ["GND", 173.3, 80.25],
        "C10.2": ["GND", 173.3, 61.05]
    }, "T03 焊盘网络或中心位置不符")
    zones = children(board, "zone")
    fills = Counter(item(p, "layer")[1] for zone in zones for p in children(zone, "filled_polygon"))
    require(fills == {"F.Cu": 23, "In1.Cu": 1, "In2.Cu": 1, "B.Cu": 5}, "T03 分层填充数不符")
    require(sum(bool(children(z, "placement")) for z in zones) == 4, "T03 布置区数不符")
    ties = sorted(next(p[2] for p in children(fp, "property") if p[1] == "Reference")
                  for fp in children(board, "footprint") if children(fp, "net_tie_pad_groups"))
    require(ties == ["NT1", "NT101", "NT102", "NT2", "NT201", "NT202", "NT3"], "T03 铜桥不符")
    gnd = [v for v in children(board, "via") if item(v, "net")[1] == "2"]
    require(len(gnd) == 140, "T03 地网独立过孔数不符")
    (target,) = [v for v in gnd if item(v, "uuid")[1] == VIA]
    require(xy(target, "at") == [162.8, 78.6] and item(target, "drill")[1] == "0.3",
            "T04 目标过孔不符")
    return {"counts": counts, "portsNetXYmm": ports, "fills": fills, "ties": ties, "gndVias": len(gnd)}


def check_coupons():
    require(framed_bytes() == FRAMED.read_bytes(), "T02 派生副本与单处增补不符")
    board = read_board(FRAMED, "bd9fe0ff3e0920b845e3f14add1a3de0260f83a14013a764ce0b75e68a1f4485")
    segment = item(board, "segment")
    length = math.dist(xy(segment, "start"), xy(segment, "end")) * 1e-3
    width = float(item(segment, "width")[1]) * 1e-3
    require(math.isclose(length, 0.1) and math.isclose(width, 2e-4), "T02 走线尺寸不符")
    for fp in children(board, "footprint"):
        pad = item(fp, "pad")
        require(pad[3] == "circle" and xy(pad, "size") == [2, 2], "T02 焊盘尺寸不符")
    data = {"PCB-T02": {"portsNetXYmm": centers(board), "currentA": 1,
                       "idealStripOhm": length / (5.95e7 * width * 35e-6),
                       "regressionDropV": [0.23, 0.25]}}
    for case, filename, digest, area in [
        ("PCB-V02", "v02_window", "2104a4213f215a0b3b8bcdb0e249ea1f45ed221492599a2ccf002393cbbb199e", 96),
        ("PCB-V05", "v05_thermal", "df4964abe5480a6a65d0a45519b17a142c487a8473f7e9a9c0d0cd786b7e8aea", 42.2),
    ]:
        pcb = read_board(ROOT / (filename + ".kicad_pcb"), digest)
        pts = item(item(item(pcb, "zone"), "filled_polygon"), "pts")
        coords = [(float(x), float(y)) for _, x, y in children(pts, "xy")]
        signed = sum(x*v - y*u for (x, y), (u, v) in zip(coords, coords[1:] + coords[:1]))
        require(abs(signed/2 - area) < 1e-10, f"{case} 实铜面积不符")
        data[case] = {"portsNetXYmm": centers(pcb), "zoneAreaMm2": area}
    pcb = read_board(ROOT / "v09_four_layer.kicad_pcb",
                     "4ffbbf19b9d78701912376932cfbc4e9e5d939a7ff0cda250ecebd9e64a55c1f")
    layers = children(item(item(pcb, "setup"), "stackup"), "layer")
    sizes = [float(item(layer, "thickness")[1]) for layer in layers]
    z = [round(sum(sizes[:i]) + sizes[i]/2 - sizes[0]/2, 6) for i in range(0, len(sizes), 2)]
    require(z == [0, 0.2, 1.4, 1.6], "V09 铜层中心高度不符")
    via = item(pcb, "via")
    d = float(item(via, "drill")[1]) * 1e-3
    data["PCB-V09-board"] = {
        "portsNetXYmm": centers(pcb), "layerCentersMm": z, "viaId": item(via, "uuid")[1],
        "layers": ["F.Cu", "In1.Cu", "B.Cu"], "currentA": [10, 0],
        "resistanceOhm": [barrel(l * 1e-3, d) for l in (z[1], z[3] - z[1])],
    }
    loop = read_board(ROOT / "v10_loop.kicad_pcb",
                      "f1687bc6d446e553f2ae611cecf467aa5bce6f8ff749c39ec6750424948fb99d")
    taps = centers(loop)
    require(taps == {
        "TP1.1": ["VOUT", 9.5, 10], "TP1.2": ["VOUT", 60.5, 10],
        "TP2.1": ["GND", 9.5, 20], "TP2.2": ["GND", 60.5, 20],
    }, "V10 的双段端口不符")
    data["PCB-V10-board"] = {"portsNetXYmm": taps, "paths": [["TP1.1", "TP1.2"], ["TP2.2", "TP2.1"]]}
    return data


def barrel(length, diameter, plating=20e-6):
    inner = diameter / 2
    return RHO * length / (math.pi * ((inner + plating)**2 - inner**2))


def analytical():
    strip = json.loads((ROOT.parent / "analytical/strip_50mm.json").read_text(encoding="utf-8"))
    l, w, t, current = (strip[k] for k in ("lengthM", "widthM", "thicknessM", "currentA"))
    require([l, w, t, current, strip["resistivityOhmM"]] == [0.05, 0.005, 35e-6, 10, RHO],
            "T01 几何、材料或激励不符")
    r = RHO * l / (w*t)
    first = barrel(1.6e-3, 0.3e-3)

    def circuit(resistance, amps=current):
        return {"resistanceOhm": resistance, "voltageDropV": resistance * abs(amps),
                "copperLossW": resistance * amps**2}

    def pair(diameter):
        second = barrel(1.6e-3, diameter)
        eq = first * second / (first + second)
        return {**circuit(eq), "branchOhm": [first, second],
                "currentA": [current * eq / first, current * eq / second]}

    return {
        "PCB-T01": [{**circuit(r, i), "currentA": i, "fixedProbeV": i*r,
                     "meanCurrentDensityApm2": i/(w*t)} for i in (current, -current, current/2)],
        "PCB-V06": circuit(r),
        "PCB-V07": {"meanCurrentDensityApm2": current / (0.002*t),
                    "resistanceLowerBoundOhm": RHO/t * ((l - 0.010)/w + 0.010/0.002)},
        "PCB-V08": [pair(0.3e-3), pair(0.14e-3)],
        "PCB-V09-ideal": circuit(2*r + first/2),
        "PCB-V10": {"supply": circuit(r), "return": circuit(r), "sum": circuit(2*r)},
        "PCB-T04": {"viaId": VIA, "currentA": 1, "assumedPlatingM": [20e-6, 10e-6],
                    "segmentResistanceRatio": barrel(1, 0.3e-3, 10e-6)/barrel(1, 0.3e-3)},
    }


if __name__ == "__main__":
    if len(sys.argv) != 1:
        sys.exit("用法为 python -B tests/pcb/coupons/reference.py")
    try:
        truth = {**check_coupons(), "PCB-T03": check_eka(), **analytical()}
        print(json.dumps(truth, ensure_ascii=False, indent=2, allow_nan=False))
    except (OSError, ValueError, KeyError, IndexError, ZeroDivisionError, StopIteration) as exc:
        sys.exit(f"试片参考数据核对失败，详情为 {exc}")
