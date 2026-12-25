"""按 PCB-T02 生成仅补板框的 padne 派生副本，不修改上游文件。"""

import hashlib
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parent
PADNE = ROOT.parent / "padne-acab836/tests/kicad/long_trace_current"
ORIGINAL = PADNE / "long_trace_current.kicad_pcb"
FRAMED = ROOT / "t02_framed.kicad_pcb"
RECT = b"""	(gr_rect
		(start 120 90)
		(end 230 100)
		(stroke (width 0.05) (type default))
		(fill none)
		(layer "Edge.Cuts")
		(uuid "00000000-0000-4000-8000-000000000201")
	)
"""


def framed_bytes():
    source = ORIGINAL.read_bytes()
    if hashlib.sha256(source).hexdigest() != (
        "b4faf20c466c3f08bcb437aaff363dddf01f8e7f8bcd75699ecbf9e0546e2637"
    ):
        raise ValueError("padne 原件摘要不符，请复核版本和换行")
    return source[:-2] + RECT + source[-2:]


if __name__ == "__main__":
    if len(sys.argv) != 1:
        sys.exit("用法为 python -B tests/pcb/coupons/frame.py")
    try:
        data = framed_bytes()
        if FRAMED.exists():
            if FRAMED.read_bytes() != data:
                sys.exit("已有的 T02 副本与预期不同，请保留本地改动并复核")
            print("T02 补框副本与原件加一处板框逐字节一致。")
        else:
            with FRAMED.open("xb") as stream:
                stream.write(data)
            print("已生成 T02 补框副本。")
    except (OSError, ValueError) as exc:
        sys.exit(f"T02 补框失败，详情为 {exc}")
