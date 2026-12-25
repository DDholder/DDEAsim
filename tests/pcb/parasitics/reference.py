"""T12 独立参考。矩形截面的直段沿长度方向解析积分，截面在无量纲区间做复合高斯积分。
不导入板级模块，不使用其网格或仿真结果。仅适用于均匀单丝电流的正交方环。
"""
from math import asinh, hypot, pi
import json


def quadrature(parts):
    # 四节点 Gauss-Legendre，区间分段以解析自积分端点附近的对数奇异性。
    for i in range(parts):
        for point, weight in [(0.8611363115940526, 0.3478548451374538),
                              (0.3399810435848563, 0.6521451548625461)]:
            for sign in (1, -1):
                u = (i + (1 + sign * point) / 2) / parts
                yield u, weight / (2 * parts)


def mutual(a, b, c, d, separation, parts):
    """两段平行导体轴向区间 [a,b]、[c,d]，截面中心相距 separation，单位 m。"""
    total = 0.0
    for x, wx in quadrature(parts):
        u, w1 = x*x, 2*x*wx
        for v, w2 in quadrature(parts):
            for side in (-1, 1):
                for du, dv in ((u, u * v), (u * v, u)):
                    r = hypot(separation + side * du * 2e-4, dv * 1e-4)

                    def primitive(z):
                        return z * asinh(z / r) - hypot(z, r)
                    section = (primitive(b - c) - primitive(a - c)
                               - primitive(b - d) + primitive(a - d))
                    total += 2 * section * (1 - du) * (1 - dv) * u * w1 * w2
    return 1e-7 * total


def square(parts):
    a, gap = 0.001, 0.00001
    resistance = (4 * a - gap) / (5.8e7 * 0.0002 * 0.0001)
    inductance = (3 * mutual(0, a, 0, a, 0, parts) + mutual(gap, a, gap, a, 0, parts)
                  - 2 * mutual(0, a, 0, a, a, parts) - 2 * mutual(0, a, gap, a, a, parts))
    return resistance, inductance


if __name__ == "__main__":
    r, l = square(64)
    assert abs(l / square(32)[1] - 1) < 1e-6
    print(json.dumps({"caseId": "PCB-T12", "resistanceOhm": r, "inductanceH": l,
                      "points": [[f, r, 2 * pi * f * l] for f in (1e4, 1e5, 1e6, 1e7, 1e8)]},
                     indent=2))
