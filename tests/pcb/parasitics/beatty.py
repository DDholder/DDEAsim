"""按公开的 IEEE 370 单端算例生成独立参考。复数为 [实部, 虚部]，端序固定为左、右。
只使用事先安装到专用参考目录的 Python 包，不修改产品依赖。
"""
from pathlib import Path
import json
import sys
import warnings

root = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(root / 'target' / 'pcb' / 'references' / 'skrf'))
from contextlib import redirect_stdout
with redirect_stdout(sys.stderr):
    import skrf
from skrf.media.mline import MLine
from skrf.media import DefinedGammaZ0
import numpy as np
import scipy
from scipy.constants import c

assert skrf.__version__ == "1.8.0" and scipy.__version__ == "1.16.3"
f = skrf.Frequency(100, 10000, 991, unit="MHz")


def microstrip(factor):
    # 单位为 m、Ω、Hz，介质与频散按 scikit-rf 示例指定。
    return MLine(w=0.003*factor, h=0.00155, ep_r=4.459, t=50e-6, frequency=f,
                 rho=1.712e-8, rough=0.15e-6, z0_port=50, tand=0.0183,
                 f_epr_tand=1e9, f_low=1000., f_high=1e12,
                 diel="djordjevicsvensson", disp="kirschningjansen")


def matrix(network, index):
    return np.stack([network.s[index].real,network.s[index].imag], axis=-1).tolist()


if __name__=="__main__":
    # 偏低频点的金属损耗模型适用范围警告保留在标准错误，避免混入机器数据。
    warnings.simplefilter("default")
    edge=DefinedGammaZ0(frequency=f,z0_port=50,gamma=f.f*(2j*np.pi/c)).line(50,"ps",z0=53.2)
    line=microstrip(1)
    side=line.line(20,"mm")
    step=microstrip(3).line(20,"mm")
    piece=side ** step ** side
    feed=line.line(25,"mm")
    left=edge ** feed
    right=feed ** edge
    measurement=left ** piece ** right
    altered=microstrip(0.92).line(25,"mm")
    thru=edge ** altered ** altered ** edge
    result=[]
    for index in [0,15,40,90,190,390,590,790,890,990]:
        result.append(dict(hz=f.f[index],dut=matrix(piece,index),fixtureLeft=matrix(left,index),
                           fixtureRight=matrix(right,index),cascade=matrix(measurement,index),twoXThru=matrix(thru,index)))
    print(json.dumps(result, separators=(",",":")))
