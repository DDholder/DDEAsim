"""Run with python -B tools/test_n4_thd.py."""

import csv
import json
import math
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

if __package__:
    from .n4_thd import analyze
else:
    from n4_thd import analyze


HEADER = "time_s,line_v,current_a,bus_v,polarity,transfer"


class V10Thd(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.path = Path(work.name) / "steady.csv"

    def write_wave(self, samples):
        with self.path.open("w", encoding="utf-8", newline="") as stream:
            writer = csv.writer(stream)
            writer.writerow(HEADER.split(","))
            for t, current in samples:
                writer.writerow((t, 0, current, 400, 1, 0))

    def cli(self):
        return subprocess.run(
            [sys.executable, "-B", Path(__file__).with_name("n4_thd.py"), self.path],
            capture_output=True, text=True, check=False,
        )

    def test_known_third_nonuniform_absolute_time(self):
        # Same DC, fundamental and third as the Rust analysis test. Double
        # the point density on positive half-cycles to expose unweighted DFTs.
        start = 1.23

        def waveform():
            k = 0
            while k <= 16000:
                phase = math.tau * k / 1600
                yield start + k / 80000, 2 + 10 * math.sin(phase) + 0.3 * math.sin(3 * phase)
                k += 1 if k % 1600 < 800 else 2

        self.write_wave(waveform())
        m = analyze(self.path)
        self.assertEqual(m["steadyStartTime"], start)
        self.assertEqual(m["windowStart"], start)
        self.assertAlmostEqual(m["windowEnd"], start + 0.2)
        self.assertEqual((m["fundamentalHz"], m["cycleCount"]), (50, 10))
        self.assertEqual((m["minHarmonic"], m["maxHarmonic"]), (2, 40))
        self.assertEqual(m["antialiasStrategy"], "cell_average_boxcar")
        self.assertEqual(m["resampleCount"], 4000)
        self.assertAlmostEqual(m["resampleRateHz"], 20000)
        self.assertAlmostEqual(m["dcOffset"], 2.0, delta=2e-5)
        self.assertAlmostEqual(m["fundamentalAmplitude"], 10.0, delta=2e-4)
        self.assertAlmostEqual(m["fundamentalRms"], 10 / math.sqrt(2), delta=2e-4)
        self.assertAlmostEqual(m["harmonicRms"]["3"], 0.3 / math.sqrt(2), delta=4e-5)
        self.assertAlmostEqual(m["thdRatio"], 0.03, delta=5e-6)
        self.assertAlmostEqual(m["thdPercent"], 3.0, delta=5e-4)
        run = self.cli()
        self.assertEqual(run.returncode, 0, run.stderr)
        self.assertEqual(json.loads(run.stdout), m)

    def test_inclusive_harmonic_band_and_cell_average(self):
        # With one linear segment per cell, averaging its two endpoints
        # attenuates harmonic h by exactly cos(pi*h/400), including h=40.
        peaks = {1: 4, 2: 1, 40: 0.5, 41: 3}
        self.write_wave(
            (k / 20000, sum(a * math.cos(math.tau * h * k / 400) for h, a in peaks.items()))
            for k in range(4001)
        )
        m = analyze(self.path)
        self.assertEqual(set(m["harmonicRms"]), {str(h) for h in range(2, 41)})
        expected = {h: a * math.cos(math.pi * h / 400) / math.sqrt(2) for h, a in peaks.items()}
        for h in (2, 40):
            self.assertAlmostEqual(m["harmonicRms"][str(h)], expected[h], places=11)
        ratio = math.hypot(expected[2], expected[40]) / expected[1]
        self.assertAlmostEqual(m["thdRatio"], ratio, places=11)

    def test_reject_missing_or_wrong_window(self):
        for points in ([], [(0, 1)], [(1, 1), (1.199999, 0)], [(1, 1), (1.22, 0)]):
            with self.subTest(points=points):
                self.write_wave(points)
                with self.assertRaisesRegex(ValueError, "endpoints|10 steady"):
                    analyze(self.path)

    def test_reject_missing_cycle_even_if_endpoints_present(self):
        self.write_wave((k / 20000, math.sin(math.tau * k / 400))
                        for k in range(4001) if not 400 < k < 800)
        with self.assertRaisesRegex(ValueError, "sample gap"):
            analyze(self.path)

    def test_reject_bad_samples(self):
        for t, current, reason in [(0.1, 1, "increasing"), (0.09, 1, "increasing"),
                                   (math.nan, 1, "non-finite"), (0.12, math.inf, "non-finite"),
                                   (0.12, "", "invalid")]:
            with self.subTest(t=t, current=current):
                self.write_wave([(0, 0), (0.1, 1), (t, current), (0.2, 0)])
                with self.assertRaisesRegex(ValueError, reason):
                    analyze(self.path)

    def test_reject_dc_only(self):
        self.write_wave((k / 20000, 1e9) for k in range(4001))
        with self.assertRaisesRegex(ValueError, "zero_fundamental"):
            analyze(self.path)

    def test_cli_reject_wrong_schema(self):
        self.path.write_text("time_s,bus_v\n0,400\n", encoding="utf-8")
        run = self.cli()
        self.assertNotEqual(run.returncode, 0)
        self.assertEqual(run.stdout, "")
        self.assertIn("current_a", json.loads(run.stderr)["error"])


if __name__ == "__main__":
    unittest.main()
