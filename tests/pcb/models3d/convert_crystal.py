"""从 KiCad 官方晶振 STEP 可复现生成同名 VRML 2.0，保留原坐标、朝向与表面颜色。"""

import hashlib
from pathlib import Path

import OCP
from OCP.BRep import BRep_Tool
from OCP.BRepMesh import BRepMesh_IncrementalMesh
from OCP.IFSelect import IFSelect_RetDone
from OCP.Quantity import Quantity_Color, Quantity_TOC_sRGB
from OCP.STEPCAFControl import STEPCAFControl_Reader
from OCP.TCollection import TCollection_ExtendedString
from OCP.TDocStd import TDocStd_Document
from OCP.TopAbs import TopAbs_FACE, TopAbs_REVERSED
from OCP.TopExp import TopExp_Explorer
from OCP.TopLoc import TopLoc_Location
from OCP.TopoDS import TopoDS
from OCP.XCAFDoc import XCAFDoc_DocumentTool, XCAFDoc_ColorSurf, XCAFDoc_ColorGen
from OCP.TDF import TDF_LabelSequence

SOURCE = Path(__file__).resolve().parent / "Crystal.3dshapes/Crystal_SMD_2016-4Pin_2.0x1.6mm.step"
SHA256 = "eea7262e5781943394ac3ed4f9d076ea60a9856fdf5911f6ab502d1fcc1b0836"


def build():
    if hashlib.sha256(SOURCE.read_bytes()).hexdigest() != SHA256 or OCP.__version__ != "7.9.3.0":
        raise ValueError("请使用原始 STEP 和 cadquery-ocp-novtk 7.9.3.0")
    reader = STEPCAFControl_Reader()
    reader.SetColorMode(True)
    doc = TDocStd_Document(TCollection_ExtendedString("MDTV-XCAF"))
    if reader.ReadFile(str(SOURCE)) != IFSelect_RetDone or not reader.Transfer(doc):
        raise ValueError("无法解析晶振 STEP")
    shapes = XCAFDoc_DocumentTool.ShapeTool_s(doc.Main())
    colors = XCAFDoc_DocumentTool.ColorTool_s(doc.Main())
    roots = TDF_LabelSequence()
    shapes.GetFreeShapes(roots)
    if roots.Length() != 1:
        raise ValueError("晶振 STEP 应仅有一个根实体")
    shape = shapes.GetShape_s(roots.Value(1))
    # 全部坐标以 mm 表示，绝对弦差 8 µm、角差 0.48 rad，单线程固定遍历次序。
    mesh = BRepMesh_IncrementalMesh(shape, 0.008, False, 0.48, False)
    if not mesh.IsDone():
        raise ValueError("晶振表面三角化失败")

    groups = {}
    faces = TopExp_Explorer(shape, TopAbs_FACE)
    count = 0
    while faces.More():
        face = TopoDS.Face_s(faces.Current())
        rgb = Quantity_Color()
        if not any(colors.GetColor(face, kind, rgb) for kind in (XCAFDoc_ColorSurf, XCAFDoc_ColorGen)):
            raise ValueError("晶振表面缺失颜色")
        key = tuple(round(v, 6) for v in rgb.Values(Quantity_TOC_sRGB))
        points, triangles = groups.setdefault(key, ([], []))
        location = TopLoc_Location()
        surface = BRep_Tool.Triangulation_s(face, location)
        transform = location.Transformation()
        offset = len(points) - 1
        for i in range(1, surface.NbNodes() + 1):
            points.append(surface.Node(i).Transformed(transform).Coord())
        for i in range(1, surface.NbTriangles() + 1):
            a, b, c = surface.Triangle(i).Get()
            if (face.Orientation() == TopAbs_REVERSED) != transform.IsNegative():
                b, c = c, b
            triangles.append((a + offset, b + offset, c + offset))
        count += 1
        faces.Next()
    if count != 168 or len(groups) != 4:
        raise ValueError("应保留 168 个曲面和 4 种颜色")

    out = [
        "#VRML V2.0 utf8",
        "# Copyright (C) 2025, KiCAD",
        "# CC BY-SA 4.0 https://creativecommons.org/licenses/by-sa/4.0/legalcode",
        "# 许可例外、免责声明与上游署名见随附 LICENSE.md 和同名 STEP 文件。",
        "# 来源 https://gitlab.com/kicad/libraries/kicad-packages3D/-/blob/66be7f6b0b52a8040093d67767ea82512ebe2c10/Crystal.3dshapes/Crystal_SMD_2016-4Pin_2.0x1.6mm.step",
        "# DDEAsim 依据原始 STEP 曲面三角化并转换为 VRML 2.0，1 单位为 2.54 mm。",
    ]
    for i, rgb in enumerate(groups):
        out.extend([
            "Shape { appearance Appearance { material DEF XTAL-" + str(i) + " Material {",
            "diffuseColor " + " ".join(map(str, rgb)),
            "} } }",
        ])
    for i, (points, triangles) in enumerate(groups.values()):
        out.extend([
            "Shape { geometry IndexedFaceSet { creaseAngle 0.50",
            "coordIndex [" + ",".join(f"{a},{b},{c},-1" for a, b, c in triangles) + "]",
            "coord Coordinate { point [" + ",".join(
                " ".join(f"{v / 2.54:.9f}" for v in point) for point in points
            ) + "] } }",
            "appearance Appearance { material USE XTAL-" + str(i) + " } }",
        ])
    return ("\n".join(out) + "\n").encode("utf-8")


if __name__ == "__main__":
    target = SOURCE.with_suffix(".wrl")
    data = build()
    target.write_bytes(data)
    print(f"{target.name}  SHA-256  {hashlib.sha256(data).hexdigest()}")
