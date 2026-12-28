"""UC32 反例只使用临时目录，不改动验收产物。"""
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / 'tools'))
from control_portable_compare import audit, compare, first_delta, register


def put(path, value):
    path.write_text(json.dumps(value), encoding='utf-8')


class RecordChecks(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.reference = Path(tmp.name) / 'reference'
        self.current = Path(tmp.name) / 'desktop'
        self.frame = dict(s=1, time=0, events=[dict(source='gate.duty', tick=30, right=True)])
        self.event = dict(self.frame['events'][0], eventIndex=0, s=1, microstep=0, time=0)
        self.result = {}
        for folder in (self.reference, self.current):
            (folder / 'waves').mkdir(parents=True)
            put(folder / 'manifest.json', dict(engine='circuit-l1/1', status='completed', digest='model',
                D=1, S=1, simulated=True, recordComplete=True,
                worker=dict(planDigest='plan', channels=[], samplePeriod=1e-5, endTime=0)))
            put(folder / 'waves/1.index.json', {})
            put(folder / 'waves/1.json', dict(frames=[self.frame]))
            put(folder / 'events.jsonl', self.event)

    def mismatch(self, path, seq=1):
        with self.assertRaises(ValueError):
            compare(self.reference, self.current, self.result)
        diff = self.result['firstDifference']
        self.assertEqual((diff['field'], diff['frame']), (path, seq))

    def test_tick(self):
        self.event['tick'] += 1
        put(self.current / 'events.jsonl', self.event)
        self.mismatch('/events/0/tick')

    def test_missing_event(self):
        (self.current / 'events.jsonl').write_bytes(b'')
        self.mismatch('/events/0')

    def test_discrete_value_kind(self):
        self.frame['events'][0]['right'] = 1
        put(self.current / 'waves/1.json', dict(frames=[self.frame]))
        self.mismatch('/waves/events/0/right')

    def test_reference_event_kind(self):
        put(self.reference / 'events.jsonl', dict(self.event, eventIndex=False))
        self.mismatch('/reference/events/0/eventIndex')

    def test_replay_event_kind(self):
        put(self.current / 'events.jsonl', dict(self.event, microstep=0.0))
        self.mismatch('/events/0/microstep')

    def test_incomplete(self):
        manifest = self.current / 'manifest.json'
        put(manifest, dict(json.loads(manifest.read_bytes()), D=0))
        self.mismatch('/manifest/D', None)

    def test_missing_frame(self):
        put(self.current / 'waves/1.json', dict(frames=[]))
        self.mismatch('/waves')

    def test_changed_plan(self):
        p = self.current / 'manifest.json'
        doc = json.loads(p.read_bytes())
        doc['worker']['planDigest'] = 'other'
        put(p, doc)
        self.mismatch('/worker/planDigest', None)

    def test_outside_inputs(self):
        out = self.current / 'new'
        with self.assertRaisesRegex(ValueError, '证据目录'):
            audit(Path('unopened'), '', self.reference, self.current, self.current, out)
        self.assertFalse(out.exists())

    def test_field_escaping(self):
        self.assertEqual(first_delta({'a/~': 2}, {})['field'], '/a~1~0')


class RunChecks(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        data = dict(runId='new', D=2001, S=2001, digest='m2', executor='worker', simulated=True)
        worker = dict(planDigest='plan', workload='circuit-l1', channels=[dict(side='right')])
        self.manifest = dict(data, recordComplete=True, worker=dict(worker, pid=1234))
        self.reply = dict(data, **worker, ok=True, match=True)
        put(self.folder / 'manifest.json', self.manifest)

    def test_all_runs_share_one_registry(self):
        seen = set()
        self.assertEqual(register(seen, self.folder, self.reply), 'new')
        for role in ['cli', 'desktop', 'replay']:
            with self.subTest(role=role), self.assertRaisesRegex(ValueError, '重复'):
                register(seen, self.folder, None if role == 'desktop' else self.reply, replay=role == 'replay')

    def test_bad_manifest(self):
        for key, value in [('runId', ' '), ('runId', 1), ('D', 2001.0), ('recordComplete', 1), ('simulated', 1)]:
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                put(self.folder / 'manifest.json', {**self.manifest, key: value})
                register(set(), self.folder)

    def test_replay_identity_and_types(self):
        for key, value in [('runId', 'other'), ('ok', 1), ('match', 1), ('match', False), ('D', 2001.0),
                           ('channels', [dict(side='left')]), ('planDigest', 'other'), ('digest', 'other')]:
            with self.subTest(key=key, value=value), self.assertRaisesRegex(ValueError, '/' + key):
                register(set(), self.folder, {**self.reply, key: value}, replay=True)

    def test_match_required_only_for_replay(self):
        self.reply.pop('match')
        register(set(), self.folder, self.reply)
        with self.assertRaisesRegex(ValueError, '/match'):
            register(set(), self.folder, self.reply, replay=True)


if __name__ == '__main__':
    unittest.main()
