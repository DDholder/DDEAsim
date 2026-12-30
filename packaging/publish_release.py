"""把已验证的暂存包切换到固定目录，只清理与旧 ZIP 内容一致的文件。"""
import hashlib
from datetime import datetime
from pathlib import Path
import re
import stat
import sys
import zipfile


ROOT = Path(__file__).resolve().parents[1]
NAME = 'DDEAsim-win-x64'
ARCHIVE = NAME + '.zip'
SUMS = 'SHA256SUMS.txt'


def digest(stream):
    h = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b''):
        h.update(block)
    return h.hexdigest()


def regular(path):
    # Python 3.10 在 Windows 上的 is_symlink 不涵盖目录联接。
    info = path.lstat()
    if stat.S_ISLNK(info.st_mode) or getattr(info, 'st_file_attributes', 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f'不处理链接或重解析点：{path}')
    return stat.S_ISREG(info.st_mode)


def files(folder):
    for path in folder.iterdir():
        if regular(path):
            yield path
        elif path.is_dir():
            yield from files(path)
        else:
            raise ValueError(f'无法确认文件类型：{path}')


def package_files(folder, *, pristine):
    """仅将摘要和 ZIP 内容都能核实的文件视为可替换产物。"""
    regular(folder)
    actual = {p.relative_to(folder).as_posix(): p for p in files(folder)}
    if not actual and not pristine:
        return []
    if ARCHIVE not in actual or SUMS not in actual:
        raise ValueError(f'{folder} 缺少压缩包或校验文件，已保留原目录。')
    with actual[ARCHIVE].open('rb') as stream:
        expected = f'{digest(stream)}  {ARCHIVE}'
    if actual[SUMS].read_text(encoding='utf-8').strip() != expected:
        raise ValueError(f'{folder} 压缩包校验失败，已保留原目录。')
    shipped = [Path(ARCHIVE), Path(SUMS)]
    with zipfile.ZipFile(actual[ARCHIVE]) as archive:
        entries = {e.filename.replace('\\', '/'): e for e in archive.infolist() if not e.is_dir()}
        if NAME + '/DDEAsim.exe' not in entries or any(not key.startswith(NAME + '/') for key in entries):
            raise ValueError(f'{folder} 不是 DDEAsim 便携包。')
        for key, entry in entries.items():
            # 路径只能来自已遍历的实际文件，绝不根据归档内的路径执行删除。
            if key in actual and actual[key].stat().st_size == entry.file_size:
                with archive.open(entry) as source, actual[key].open('rb') as local:
                    if digest(source) == digest(local):
                        shipped.append(actual[key].relative_to(folder))
        if pristine and (len(shipped) != len(actual) or len(shipped) != len(entries) + 2):
            raise ValueError('暂存目录与压缩包的文件清单或内容不一致。')
    return shipped


def publish(root, stage):
    root = root.resolve()
    if stage.parent != root or not re.fullmatch(r'\.release-stage-[a-f0-9]{32}', stage.name):
        raise ValueError('只能发布仓库根目录下的专用暂存包。')
    package_files(stage, pristine=True)
    latest = root / 'Release'
    if not latest.exists():
        stage.rename(latest)
        return

    # 只有本次发布独占旧目录后才比较文件，避免按切换前的清单清理刚保存的工程。
    regular(latest)
    if not latest.is_dir():
        raise ValueError(f'发布位置不是目录：{latest}')
    data = root / '本地数据'
    data.mkdir(exist_ok=True)
    regular(data)
    previous = data / datetime.now().strftime('发布前-%Y%m%d-%H%M%S-%f')
    latest.rename(previous)
    try:
        if previous.resolve().parent != data:
            raise ValueError(f'备份路径越界：{previous}')
        shipped = package_files(previous, pristine=False)
        stage.rename(latest)
    except BaseException:
        previous.rename(latest)
        raise

    try:
        remove_shipped(previous, shipped)
    except OSError as exc:
        print(f'[发布] 新版已发布，旧包清理未完成。请检查 {previous}（{exc}）', file=sys.stderr)


def remove_shipped(previous, shipped):
    folders = {previous}
    for relative in reversed(shipped):
        file = previous / relative
        file.unlink()
        folders.update(previous / parent for parent in relative.parents)
    for folder in sorted(folders, key=lambda p: len(p.parts), reverse=True):
        if not any(folder.iterdir()):
            folder.rmdir()
    if previous.exists():
        print(f'[发布] 本机新增及修改的文件已保留在 {previous}')


if __name__ == '__main__':
    try:
        publish(ROOT, Path(sys.argv[1]))
    except (ValueError, OSError, zipfile.BadZipFile) as exc:
        sys.exit(f'[发布] {exc}')
    print(f'[发布] 最新便携包位于 {ROOT / "Release"}')
