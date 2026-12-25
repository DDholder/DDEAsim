"""计算候选身份。指纹绑定真实可运行文件、工作台发布包和声明的能力目录。"""
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / os.environ.get('CARGO_TARGET_DIR', 'target') / 'release'
DIST = ROOT / 'ui/packages/workbench/dist'
CATALOG = ROOT / 'tests/topology/capabilities.json'


def identity(binary=BIN, ui=DIST, catalog=CATALOG):
    paths = {name: binary / name for name in ['desktop_host.exe', 'ddea.exe', 'ddea_worker.exe']}
    for name in ('WebView2Loader.dll', 'ddea_cblock_runner.exe', 'ddea_llc.exe', 'ddea_diff.exe',
                 'ddea_spice.exe', 'ddea_g1_firmware.dll'):
        if (binary / name).exists():
            paths[name] = binary / name
    paths['capabilities.json'] = catalog
    if not (ui / 'index.html').is_file():
        raise FileNotFoundError('缺少工作台生产包')
    paths.update({'ui/' + p.relative_to(ui).as_posix(): p for p in ui.rglob('*') if p.is_file()})
    files = {name: hashlib.sha256(file.read_bytes()).hexdigest() for name, file in paths.items()}
    fingerprint = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
    return dict(candidate=fingerprint, files=files)


def freeze(folder):
    expected = identity()
    folder.mkdir(parents=True, exist_ok=False)
    for name in expected['files']:
        src = CATALOG if name == 'capabilities.json' else DIST / name[3:] if name.startswith('ui/') else BIN / name
        out = (folder if name == 'capabilities.json' or name.startswith('ui/') else folder / 'release') / name
        out.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, out)
    if identity(folder / 'release', folder / 'ui', folder / 'capabilities.json') != expected:
        raise RuntimeError('复制过程中候选发生变化')
    (folder / 'candidate.json').write_text(json.dumps(expected, indent=2), encoding='utf8')
    print(expected['candidate'])


if __name__ == '__main__':
    freeze(Path(sys.argv[1]))
