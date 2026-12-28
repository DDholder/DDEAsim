"""按 V10 冷暖各 20 次，真实 CLI 求解、发布、WebView2 消费与图形绘制。"""
import json
import os
from pathlib import Path
import secrets
import shutil
import sys
import unittest

from webview2_g2 import ROOT, HOST, CLI, UI, exercise
sys.path.insert(0, str(ROOT / "tools"))
from control_performance import check_samples, sample, system, peak
from control_evidence import write, digest


class WebView2Performance(unittest.TestCase):
    def test_uc29_display(self):
        target = Path(os.environ["DDEA_U9_EVIDENCE"]).resolve()
        folder = target / "ui-samples"
        folder.mkdir()
        cli = Path(os.environ.get("DDEA_U9_CLI", CLI)).resolve(strict=True)
        baseline = Path(os.environ["DDEA_U7_EVIDENCE"]).resolve(strict=True)
        ui = Path(os.environ.get("DDEA_TOPOLOGY_UI", UI))
        count = int(os.environ.get("DDEA_U9_REPEAT", "20"))
        self.assertTrue(1 <= count <= 100)
        rows = []
        bins = {str(p): digest(p) for p in (HOST, cli, ui / "index.html")}
        for start in ("cold", "warm"):
            for offset in range(0, count, 5):
                batch = min(5, count-offset)
                local = []
                def measure():
                    self.assertLess(len(local), batch)
                    dest = folder / f"{start}-ui-{offset+len(local):02}"
                    result = sample(cli, dest, "ui", start)
                    local.append(result)
                    return dict(path=result["record"], id=result["runId"], name=result["case"])
                launch = folder / f"launch-{start}-{offset:02}"
                launch.mkdir()
                entry = launch / "second-order.ddea"
                shutil.copyfile(ROOT / "tests/control/unified/independent" / entry.name, entry)
                driver = launch / "driver.js"
                token = secrets.token_hex(16)
                script = Path(__file__).with_suffix(".js").read_text(encoding="utf8")
                driver.write_text("const perf = " + json.dumps(dict(count=batch, key=token)) + ";\n" + script,
                                  encoding="utf8")
                info, _ = exercise(entry, driver=driver, ui_dir=ui, measurement=(token, measure, peak))
                write(launch / "display.json", info)
                self.assertEqual(len(info["rows"]), batch)
                for item, view in zip(local, info["rows"], strict=True):
                    self.assertEqual(view["drawnWindow"], "[0,0.2]")
                    item.update(view, hostPeakWorkingSetBytes=info["hostPeakWorkingSetBytes"])
                    rows.append(item)
                print(f"{start} 工作台已完成 {offset+batch} 次", flush=True)
        groups = check_samples(folder, rows, baseline, count)
        self.assertEqual(bins, {p: digest(Path(p)) for p in bins})
        write(folder / "performance.json", dict(system=system(), binaries=bins,
              cliSha256=digest(cli), groups=groups, rows=rows, acceptedCount=count >= 20))


if __name__ == "__main__":
    unittest.main()
