"""Offline Windows Release builds in a private source copy. Run in VS x64 Developer PowerShell."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
PRODUCTS = ['ddea', 'ddea_worker', 'ddea_diff', 'desktop_host']


def dependencies(cache):
    result = []
    for key in ('EIGEN', 'NLOHMANN_JSON', 'WEBVIEW2'):
        name = 'FETCHCONTENT_SOURCE_DIR_' + key
        path = next((line.partition('=')[2] for line in cache.read_text(encoding='utf8').splitlines()
                     if line.startswith(name + ':')), '')
        if not path or not Path(path).is_dir():
            raise ValueError(f'Set {name} in the supplied CMake cache to a local directory')
        result.append(f'-D{name}={path}')
    return result


def copy_sources(dest):
    # Both implementations live together in this worktree. Don't touch the
    # originals, pull build caches across, or require Rust sources to be staged.
    files = subprocess.check_output(['git', 'ls-files', '-z', '--', 'libs', 'apps', 'CMakeLists.txt'], cwd=ROOT)
    for file in files.decode().split('\0')[:-1] + ['Cargo.toml', 'Cargo.lock']:
        (dest / file).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / file, dest / file)
    shutil.copytree(ROOT / 'crates', dest / 'crates', ignore=shutil.ignore_patterns('target', '__pycache__'))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('cache', type=Path, help='CMakeCache.txt with three local FETCHCONTENT_SOURCE_DIR_* values')
    p.add_argument('--jobs', type=int, default=6)
    args = p.parse_args()
    deps = dependencies(args.cache)
    for tool in ('cl', 'cmake', 'cargo', 'ninja'):
        if not shutil.which(tool):
            p.error('Not on PATH: ' + tool)
    (ROOT / 'target').mkdir(exist_ok=True)
    out = Path(tempfile.mkdtemp(prefix='perf-', dir=ROOT / 'target'))
    print(out, flush=True)
    src = out / 'src'
    copy_sources(src)
    env = dict(os.environ, CARGO_INCREMENTAL='0')
    for name in ('RUSTC_WRAPPER', 'RUSTC_WORKSPACE_WRAPPER', 'RUSTFLAGS', 'CL', '_CL_'):
        env.pop(name, None)
    jobs = str(args.jobs)
    data = {'jobs': args.jobs, 'revision': subprocess.check_output(['git','rev-parse','HEAD'],cwd=ROOT).decode().strip(),
            'rustc': subprocess.check_output(['rustc','-V']).decode().strip(), 'msvc': shutil.which('cl'), 'runs': []}
    for label in ('cpp1', 'rust1', 'rust2', 'cpp2'):
        target = out / label
        cpp = label.startswith('cpp')
        row = {'name': label}
        data['runs'].append(row)

        def measure(stage, cmd):
            with (out / f'{label}-{stage}.log').open('wb') as log:
                log.write((subprocess.list2cmdline(cmd) + '\n').encode())
                log.flush()
                start = time.perf_counter()
                subprocess.run(cmd, cwd=src, env=env, stdout=log, stderr=subprocess.STDOUT,
                               timeout=900, check=True)
                row[stage] = time.perf_counter() - start
            print(label, stage, round(row[stage], 3), flush=True)
            (out / 'build.json').write_text(json.dumps(data, indent=2), encoding='utf8')

        if cpp:
            measure('configure', ['cmake','-S','.', '-B',target,'-G','Ninja','-DCMAKE_BUILD_TYPE=Release',
                                  '-DBUILD_TESTING=OFF','-DFETCHCONTENT_FULLY_DISCONNECTED=ON',*deps])
            cmd = ['cmake','--build',target,'--parallel',jobs,'--target',*PRODUCTS]
            unit = src / 'libs/g1/buck.cpp'
        else:
            cmd = ['cargo','build','--offline','--locked','--release','-j',jobs,'--target-dir',target,
                   '-p','ddea-cli','-p','ddea-app','-p','ddea-desktop']
            for product in PRODUCTS:
                cmd += ['--bin', product]
            unit = src / 'crates/g1/src/lib.rs'
        measure('compile', cmd)
        row['clean'] = row.get('configure', 0) + row['compile']
        original = unit.read_bytes()
        msg = b'Buck workload exhausted'
        if original.count(msg) != 1:
            raise ValueError(unit)
        for idx, content in enumerate([original.replace(msg, msg + b'!'), original], 1):
            measure('noop' + str(idx), cmd)
            unit.write_bytes(content)
            measure('edit' + str(idx), cmd)
    print('Build results:', out / 'build.json', flush=True)


if __name__ == '__main__':
    main()
