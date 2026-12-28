"""UC09 独立控制工作台断点、单步、精确事件与原生记录重放。"""
import json
import os
from pathlib import Path
import shutil
import tempfile
import unittest

from webview2_g2 import HOST, ROOT, UI, cli, exercise, read, recorded_frames
from webview2_topology import evidence


CASE = ROOT / 'tests/control/unified/independent/local-signals.ddea'
SOURCES = ['delay.out', 'gain.out', 'limit.out', 'ref.out', 'sum.out', 'x.out']


class WebView2Control(unittest.TestCase):
    def test_control_tuning(self):
        source = CASE.with_name('second-order.ddea')
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            entry = folder / source.name
            shutil.copyfile(source, entry)
            data, _ = exercise(entry, driver=Path(__file__).with_suffix('.js'),
                               ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
            evidence('control-uc13-14', data)
            self.assertEqual(entry.read_bytes(), source.read_bytes())
            self.assertEqual(len(data['requests']), 2)
            self.assertIn('controller', data['diff'])
            self.assertIn('0.25', data['diff'])
            self.assertNotEqual(data['result']['parameterVersion'], data['restored']['parameterVersion'])
            for request, key, kp in zip(data['requests'], ('result', 'restored'), (0.25, 0.2)):
                self.assertEqual(request['format'], 'ddea.control-loop/1')
                controller = next(x for x in request['blocks'] if x['id'] == 'controller')
                self.assertEqual(controller['params']['kp'], kp)
                self.assertEqual(controller['params']['kd'], 1.5e-5)
                self.assertEqual(data[key]['pathIds'], ['controller', 'error', 'plant'])
                path = folder / (key + '.json')
                path.write_text(json.dumps(request), encoding='utf-8')
                replay = cli('tune', path)
                self.assertEqual(replay['parameterVersion'], data[key]['parameterVersion'])
                self.assertEqual(replay['responses'], data[key]['responses'])

    def test_local_signals(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            entry = folder / CASE.name
            shutil.copyfile(CASE, entry)
            result, _ = exercise(entry, driver=Path(__file__).with_suffix('.js'),
                                 ui_dir=Path(os.getenv('DDEA_TOPOLOGY_UI', UI)))
            evidence('control-uc09-desktop', dict(host=str(HOST), smoke=read(folder / 'smoke.json'), result=result))
            self.assertTrue(entry.samefile(result['sourcePath']))
            self.assertEqual(entry.read_bytes(), CASE.read_bytes())
            self.assertGreater(result['tracks'], 0)
            self.assertIn('control-unified/1', result['revision'])
            job = result['completed']['job']
            run_id = job['runId']
            self.assertEqual(result['actions'], [['control.step.v1', run_id], ['job.resume', run_id]])
            self.assertTrue(result['completed']['simulated'])
            run = Path(job['outDir'])
            self.assertTrue(run.parent.samefile(folder / '.ddea_runs'))
            manifest = read(run / 'manifest.json')
            self.assertEqual(manifest['engine'], 'control-unified/1')
            self.assertTrue(manifest['simulated'])
            self.assertEqual((manifest['S'], manifest['D']), (6, 6))
            frozen = read(run / 'snapshot/input.json')['model']
            for field in ['projectId', 'clocks', 'components', 'controlLinks', 'experiment']:
                self.assertEqual(frozen[field], read(entry)[field], field)

            frames = list(recorded_frames(run))
            self.assertEqual(len(frames), 6)
            self.assertEqual(frames[0]['planDigest'], manifest['worker']['planDigest'])
            self.check_trace(frames)
            events = [event for frame in frames for event in frame['events']]
            for phase, count, index in [('paused', 2, 6), ('stepped', 3, 12), ('completed', 6, 20)]:
                with self.subTest(phase=phase):
                    row = result[phase]
                    self.assertEqual(row['job']['runId'], run_id)
                    self.assertEqual(row['job']['frozenRevision'], job['frozenRevision'])
                    self.assertEqual(row['eventCount'], min(count, 5) * 6)
                    self.assertEqual(row['samples'], [['limit.out', count]])
                    self.assertEqual(row['event']['sequence'], index)
                    source = events[index]
                    self.assertEqual(row['event']['source'], source['source'])
                    self.assertEqual(row['event']['time'], source['eventTime'])
                    self.assertEqual(row['event']['tick'], source['tick'])
                    self.assertEqual(row['event']['stateChanges'], {
                        key: source[key] for key in
                        ('left', 'right', 'clockId', 'sequence', 'tick', 'microstep', 'inputs', 'state')
                    })
                    self.assertIn(f"t⁻ {source['left']} → t⁺ {source['right']}", row['detail'])
                    self.assertIn(f"in={source['inputs']['in']}", row['detail'])
                    if source['source'] == 'delay.out':
                        self.assertIn(f"存储值={source['state']['stored']}", row['detail'])

            replay_dir = folder / 'replay'
            replay = cli('replay', run, '--out', replay_dir)
            self.assertTrue(replay['match'] and replay['simulated'])
            self.assertEqual(replay['planDigest'], manifest['worker']['planDigest'])
            self.assertEqual(list(recorded_frames(replay_dir)), frames)
            proof = dict(paused=2, stepped=3, frames=len(frames), events=len(events),
                         finalTime=frames[-1]['time'], planDigest=replay['planDigest'], replay=True)
            evidence('control-uc09-replay', dict(proof=proof, manifest=manifest, frames=frames, replay=replay))
            print(json.dumps(proof, ensure_ascii=False), flush=True)

    def check_trace(self, frames):
        # 独立按原始工程复算，覆盖阶跃时刻、单位延时、饱和及终点只记录。
        previous = 0.125
        for n, frame in enumerate(frames):
            self.assertEqual(frame['s'], n + 1)
            self.assertEqual(frame['time'], n / 100_000)
            if n == 5:
                self.assertEqual(frame['events'], [])
                self.assertEqual(frame['values'], frames[n - 1]['values'])
                continue
            x = 1 if n < 2 else -1
            total = 2 * x - 3 * 0.25 + 0.125
            gain = 0.5 * total
            expected = [previous, gain, max(-0.5, min(0.5, previous)), 0.25, total, x]
            self.assertEqual(frame['values'], {'limit.out': expected[2]})
            self.assertEqual(frame['units'], {'limit.out': '1'})
            self.assertEqual([e['source'] for e in frame['events']], SOURCES)
            for event, right in zip(frame['events'], expected, strict=True):
                self.assertEqual((event['clockId'], event['sequence'], event['microstep']), ('sample', n, 0))
                self.assertEqual(event['tick'], n * 10_000_000)
                self.assertEqual(event['eventTime'], frame['time'])
                self.assertEqual(event['right'], right)
            self.assertEqual(frame['events'][0]['state'], {'stored': gain})
            previous = gain


if __name__ == '__main__':
    unittest.main()
