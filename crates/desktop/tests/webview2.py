"""Run after pnpm -r build and cargo build --release -p ddea-desktop on Windows.

    python crates/desktop/tests/webview2.py -v

This exercises the actual React canvas and the named mapping -> WebView2 shared
buffer path. No injected scripts, browser automation or test-only host options.
"""
import json
import mmap
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest
import uuid
import zlib

ROOT = Path(__file__).resolve().parents[3]
HOST = Path(os.getenv('DDEA_DESKTOP_HOST', ROOT / 'target/release/desktop_host.exe'))
UI = ROOT / 'ui/packages/workbench/dist'


def waveform():
    # One committed slot with an even sequence, two analog signals, S=D=16.
    points = 16
    samples = b''.join(
        struct.pack('<ddIB3x', k * 1e-5, 12 + k if signal == 0 else 2 - k / points, signal, 0)
        for k in range(points) for signal in (0, 1)
    )
    header = struct.pack('<4sHH6Id4Q56x', b'DDEA', 1, 0, 128, 2, 2, points * 2,
                         2, 0, 1e-8, points, points, 1, 2)
    dictionary = (struct.pack('<64s16sBB6x', b'v_out', b'V', 0, 0) +
                  struct.pack('<64s16sBB6x', b'i_l', b'A', 1, 0))
    slot = struct.pack('<4Q2I2dI4x', 2, 1, 1, points, points * 2, 0,
                       0, (points - 1) * 1e-5, zlib.crc32(samples)) + samples
    return header + dictionary + slot + bytes(len(slot))


class WebView2(unittest.TestCase):
    def smoke(self, *args, code=0):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / '报告.json'
            process = subprocess.run([HOST, '--smoke', '--ui-dir', UI,
                                      '--smoke-report', output, *args], timeout=40)
            report = json.loads(output.read_text(encoding='utf-8'))
            self.assertEqual(process.returncode, code, report)
            self.assertEqual(report['exitCode'], code)
            self.assertEqual(report['ok'], code == 0)
            self.assertFalse(Path(report['userDataDir']).exists(), report)
            return report

    def test_named_mapping(self):
        name = 'Local\\DDEA_Desktop_' + uuid.uuid4().hex
        data = waveform()
        with mmap.mmap(-1, len(data), tagname=name) as region:
            region[:] = data
            report = self.smoke('--shm', name)
            self.assertEqual(region[:], data, 'Consumer modified the mapping')
        self.assertEqual(report['fixtureId'], name)
        self.assertEqual(report['stage'], 'scope.rendered')
        self.assertTrue(report['sharedBufferPosted'])
        self.assertTrue(report['sharedBufferReceived'])
        self.assertGreater(report['sharedBufferBytes'], 0)
        self.assertEqual(report['envelopeSignalCount'], 2)
        self.assertGreater(report['envelopeBucketCount'], 0)
        self.assertGreater(report['renderedVertexCount'], 0)
        self.assertEqual(report['verifiedPrefixD'], 16)
        self.assertTrue(report['isComplete'])

    def test_missing_mapping(self):
        report = self.smoke('--shm', 'Local\\missing_' + uuid.uuid4().hex, code=2)
        self.assertEqual(report['stage'], 'run_error')
        self.assertFalse(report['scopeRendered'])
        self.assertTrue(report['diagnostics'])

    def test_control_mode(self):
        report = self.smoke('--mode', 'control', '--fixture',
                            ROOT / 'tests/app/fixtures/v01_rc_analytical.json')
        self.assertEqual(report['mode'], 'control')
        self.assertTrue(report['scopeRendered'])
        self.assertGreater(report['rawSampleCount'], 0)
        self.assertFalse(report['sharedBufferPosted'])

    def test_unresponsive_ui(self):
        with tempfile.TemporaryDirectory() as empty:
            (Path(empty) / 'index.html').write_text('<!doctype html><title>No bridge</title>')
            report = self.smoke('--ui-dir', empty, '--smoke-timeout-ms', '3000', code=5)
        self.assertTrue(report['timedOut'])
        self.assertFalse(report['scopeRendered'])


if __name__ == '__main__':
    unittest.main()
