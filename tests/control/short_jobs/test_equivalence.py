"""基于真实短作业记录的核对器回归。所有反例都在临时副本上制造。"""
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from equivalence import compare


ROOT = Path(__file__).resolve().parents[3]
PAIRED = Path(os.environ.get("DDEA_SHORT_PAIRED", ROOT / "target/acceptance/control-U9-da_nph83/paired"))


@unittest.skipUnless(PAIRED.is_dir(), "需用 DDEA_SHORT_PAIRED 指定 U9 的 paired 原始记录目录")
class ShortJobChecks(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.source = PAIRED / "V06/candidate-1/record"
        self.copy = Path(tmp.name) / "record"
        shutil.copytree(self.source, self.copy)

    def change(self, name, update):
        path = self.copy / name
        data = json.loads(path.read_bytes())
        update(data)
        path.write_text(json.dumps(data), encoding="utf-8")

    def mismatch(self, pattern):
        with self.assertRaisesRegex(ValueError, pattern):
            compare(self.source, self.copy)

    def test_u0_against_candidate(self):
        for case, totals in [("C", (101, 6, 0)), ("V06", (101, 15, 646))]:
            with self.subTest(case=case):
                result = compare(PAIRED / case / "previous-1/record", PAIRED / case / "candidate-1/record")
                self.assertEqual((result["frames"], result["channels"], result["events"]), totals)
                if case == "C":
                    self.assertEqual(result["transitions"], {'Y["fast"]': [.0002], 'Y["slow"]': [.0002]})

    def test_distinct_runs(self):
        def identity(m):
            m.update(runId="a"*32, projectRoot="D:/Other")
            m["worker"]["pid"] = 2
        self.change("manifest.json", identity)
        self.assertTrue(compare(self.source, self.copy)["ok"])

    def test_channel_side(self):
        self.change("manifest.json", lambda m: m["worker"]["channels"][0].update(side="left"))
        self.mismatch("channels/0/side")

    def test_plan(self):
        self.change("manifest.json", lambda m: m["worker"].update(planDigest="f"*64))
        self.mismatch("worker/planDigest")

    def test_incomplete(self):
        self.change("manifest.json", lambda m: m.update(recordComplete=False))
        self.mismatch("recordComplete")

    def test_microstep(self):
        self.change("waves/2.json", lambda b: b["frames"][1].update(microstep=1))
        self.mismatch("第 66 帧/microstep")

    def test_time(self):
        self.change("waves/1.json", lambda b: b["frames"][1].update(time=.00001+1e-18))
        self.mismatch("第 2 帧/time")

    def test_signed_zero(self):
        self.change("waves/1.json", lambda b: b["frames"][0].update(time=-0.))
        self.mismatch("第 1 帧/time")

    def test_signal(self):
        self.change("waves/2.json", lambda b: b["frames"][-1]["values"].update({'Y["duty"]': .5}))
        self.mismatch('第 101 帧/values/Y')

    def test_event_order(self):
        self.change("waves/1.json", lambda b: b["frames"][0]["events"].reverse())
        self.mismatch("第 1 帧/events/0/")

    def test_raw_event_timestamp(self):
        path = self.copy / "events.jsonl"
        lines = path.read_bytes().splitlines(keepends=True)
        first = json.loads(lines[0])
        first["eventTime"] = 1e-12
        lines[0] = json.dumps(first).encode() + b"\n"
        path.write_bytes(b"".join(lines))
        self.mismatch("第 1 行，第 1 帧/eventTime")

    def test_event_file_truncated(self):
        path = self.copy / "events.jsonl"
        path.write_bytes(path.read_bytes().splitlines(keepends=True)[0])
        self.mismatch("第 2 行缺失")

    def test_index(self):
        self.change("waves/2.index.json", lambda b: b["events"].update(offset=0))
        self.mismatch("events/offset")

    def test_inconsistent_reference(self):
        self.change("waves/1.index.json", lambda b: b.update(waveFnv1a64=0))
        with self.assertRaisesRegex(ValueError, "waveFnv1a64"):
            compare(self.copy, self.copy)


if __name__ == "__main__":
    if not PAIRED.is_dir():
        raise SystemExit("缺少 U9 记录，请将 DDEA_SHORT_PAIRED 指向 paired 原始记录目录。")
    unittest.main()
