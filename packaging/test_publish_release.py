"""独立临时工作树中的发布切换与本机数据保护回归。"""
import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from publish_release import ARCHIVE, NAME, SUMS, publish


class PublishRelease(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.stage = self.root / ('.release-stage-' + 'a' * 32)
        self.release = self.root / 'Release'
        self.build(b'v1')
        publish(self.root, self.stage)

    def build(self, version):
        files = {'DDEAsim.exe': version, 'fixtures/buck.ddec': version, 'ui/' + version.decode(): version}
        self.stage.mkdir()
        archive = self.stage / ARCHIVE
        with zipfile.ZipFile(archive, 'w') as zf:
            for name, body in files.items():
                path = self.stage / NAME / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(body)
                zf.writestr(NAME + '/' + name, body)
        digest = hashlib.sha256(archive.read_bytes()).hexdigest()
        (self.stage / SUMS).write_text(f'{digest}  {ARCHIVE}\n', encoding='utf-8')

    def test_replace(self):
        self.build(b'v2')
        publish(self.root, self.stage)
        self.assertEqual((self.release / NAME / 'DDEAsim.exe').read_bytes(), b'v2')
        self.assertFalse((self.release / NAME / 'ui/v1').exists())
        self.assertFalse(self.stage.exists())
        self.assertFalse(list((self.root / '本地数据').glob('*')))

    def test_preserve_local_files(self):
        changes = {NAME + '/fixtures/buck.ddec': b'edit', NAME + '/fixtures/.ddea_runs/1': b'run',
                   '独立工程.ddec': b'new'}
        for name, content in changes.items():
            path = self.release / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(content)
        self.build(b'v2')
        publish(self.root, self.stage)
        backup, = (self.root / '本地数据').iterdir()
        self.assertEqual({p.relative_to(backup).as_posix(): p.read_bytes()
                          for p in backup.rglob('*') if p.is_file()}, changes)
        self.assertEqual((self.release / NAME / 'fixtures/buck.ddec').read_bytes(), b'v2')

    def test_refuse_mismatch(self):
        self.build(b'v2')
        (self.stage / NAME / 'DDEAsim.exe').write_bytes(b'bad')
        with self.assertRaises(ValueError):
            publish(self.root, self.stage)
        self.assertEqual((self.release / NAME / 'DDEAsim.exe').read_bytes(), b'v1')

    def test_unmanaged_directory(self):
        self.build(b'v2')
        (self.release / SUMS).unlink()
        with self.assertRaises(ValueError):
            publish(self.root, self.stage)
        self.assertEqual((self.release / NAME / 'DDEAsim.exe').read_bytes(), b'v1')

    def test_failed_switch(self):
        self.build(b'v2')
        rename = Path.rename

        def fail_on_stage(path, destination):
            if path == self.stage:
                raise PermissionError('模拟目录被占用')
            return rename(path, destination)

        with patch.object(Path, 'rename', fail_on_stage), self.assertRaises(PermissionError):
            publish(self.root, self.stage)
        self.assertEqual((self.release / NAME / 'DDEAsim.exe').read_bytes(), b'v1')
        self.assertTrue((self.release / ARCHIVE).is_file())


if __name__ == '__main__':
    unittest.main()
