"""有限正方形电容的独立边界元基准，均匀无限介质，零厚度金属，含边缘场。
利用两片板上的反对称电荷，仅需求解上板的势系数矩阵。采用零填充卷积和共轭梯度，
每个常量面元对配点的等效势用矩形积分解析式计算。独立于产品的投影面积模型。
"""
import json
import numpy as np


def capacitance(n):
    pitch = 0.01 / n
    gap = 0.0001 / pitch
    indices = np.minimum(np.arange(2*n), 2*n - np.arange(2*n))
    x, y = indices[None,:], indices[:,None]

    def primitive(a, b, z):
        r = np.sqrt(a*a + b*b + z*z)
        term = 0 if z == 0 else z * np.arctan((a*b)/(z*r))
        return a*np.arcsinh(b/np.hypot(a,z)) + b*np.arcsinh(a/np.hypot(b,z)) - term

    def panel(z):
        return sum(u*v*primitive(x+u/2,y+v/2,z) for u in (1,-1) for v in (1,-1))

    length = 2*n, 2*n
    h = np.fft.rfft2(panel(0)-panel(gap))
    q = np.zeros((n,n))
    r = np.full((n,n), 0.5)
    p = r.copy()
    rr = np.sum(r*r)
    for it in range(500):
        ap = np.fft.irfft2(np.fft.rfft2(p,s=length)*h, s=length)[:n,:n]
        alpha = rr/np.sum(ap*p)
        q += alpha*p
        r -= alpha*ap
        rr_new = np.sum(r*r)
        if np.sqrt(rr_new) <= n*1e-10:
            return float(np.sum(q)*pitch*4*np.pi*8.8541878128e-12*4)
        p = r+(rr_new/rr)*p
        rr=rr_new
    raise RuntimeError("有限极板参考未收敛")


if __name__=="__main__":
    c=[capacitance(n) for n in [64,128,256]]
    print(json.dumps({"caseId":"PCB-T13","cellsPerSide":[64,128,256],"capacitanceF":c}, indent=2))
