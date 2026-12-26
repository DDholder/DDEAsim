"""运行 python -B -X utf8 tools/test_pcb_3d_placements.py 核对原板与正反面变换。"""
import unittest
from collections import Counter

if __package__:
    from .pcb_3d_placements import OUTPUT, extract, generate
else:
    from pcb_3d_placements import OUTPUT, extract, generate


class EkaTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.output, cls.parts, cls.layers = generate()

    def test_placements(self):
        self.assertEqual(self.output, OUTPUT.read_text(encoding="utf-8"))
        self.assertEqual(len(self.parts), 119)
        self.assertEqual(Counter(p["angle"] for p in self.parts), {0: 42, 90: 34, 180: 27, -90: 16})
        self.assertEqual({p["ref"] for p in self.parts if p["back"]}, {"R24", "C102", "C202"})
        refs = Counter(p["ref"] for p in self.parts if not p["models"])
        self.assertEqual((sum(refs.values()), refs["G***"], refs["REF**"]), (18, 3, 4))
        models = [m for p in self.parts for m in p["models"]]
        self.assertEqual((len(models), len({m["path"] for m in models})), (101, 23))
        self.assertFalse(any("$" in m["path"] for m in models))

    def test_silk(self):
        front, back = self.layers["front"], self.layers["back"]
        for layer, counts in ((front, [428, 66, 11, 23, 121]), (back, [8, 4, 0, 0, 3])):
            self.assertEqual([len(layer[k]) for k in ("lines", "arcs", "circles", "polys", "texts")], counts)
        labels = {item["text"]: item for item in front["texts"]}
        self.assertTrue(set(labels).isdisjoint({"REF**", "G***", "LOGO", "NT1"}))
        self.assertIn("12V|10A\n", labels)
        self.assertEqual(labels["R7"]["angle"], 0)
        # C8 的局部点 (1.1, 9.5) 随封装旋转 -90°。文字角度已按板坐标保存。
        self.assertEqual([labels["C8"][k] for k in ("x", "y", "angle", "align")], [137, 102.85, 0, "left"])
        self.assertIn([139.5, 100, 147.5, 100, 0.1], front["lines"])
        self.assertIn([139.5, 56.2, 0.0635, 0.3], front["circles"])
        self.assertEqual(sum(len(p["points"]) // 2 for p in front["polys"]), 4382)
        # 背面几何的局部坐标已经翻面。镜像是文字绘制属性，不能再次翻转中心点。
        self.assertIn([118.95, 61, 120.55, 61, 0.12], back["lines"])
        self.assertTrue(all(t["mirror"] for t in back["texts"]))
        self.assertEqual({t["text"]: (t["x"], t["y"], t["angle"]) for t in back["texts"]},
                         {"R24": (121.4, 62.5, 90), "C102": (129.415, 86.83, 0), "C202": (129.415, 68.58, 0)})

    def test_multiple_models(self):
        source = '''(kicad_pcb (footprint "库:(测试)" (layer "B.Cu") (at 2 -1 22.5)
          (property "Reference" "A" (at 5 0 180) (layer "B.SilkS") (hide yes))
          (property "Value" "带括号 (c)")
          (model "${KICAD9_3DMODEL_DIR}/a.3dshapes/body.wrl"
              (offset (xyz .01 1.25 -3)) (scale (xyz 3 2 4.5)) (rotate (xyz 10 5 90)))
          (model "b.3dshapes/test.wrl")))'''
        parts, layers = extract(source)
        self.assertEqual(layers["back"]["texts"], [])
        self.assertEqual(parts[0]["models"], [
            {"path": "a.3dshapes/body.wrl", "offset": [0.01, 1.25, -3], "scale": [3, 2, 4.5], "rotate": [10, 5, 90]},
            {"path": "b.3dshapes/test.wrl", "offset": [0, 0, 0], "scale": [1, 1, 1], "rotate": [0, 0, 0]},
        ])
        for bad in (source[:-1], source.replace("b.3dshapes/", "../"), source.replace("22.5", "nan")):
            with self.assertRaises(ValueError):
                extract(bad)


if __name__ == "__main__":
    unittest.main()
