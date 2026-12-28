import { useState } from 'react';
import type { SchematicDocument } from '@ddea/canvas';
import type { UpgradePreview } from '../bridge.js';
import { StudioDialog, Tool } from './StudioTools.js';

type Props = {
  legacy: boolean;
  sourcePath: string;
  document: SchematicDocument;
  dirty: boolean;
  busy: boolean;
  original?: string;
  revert: (entry: string) => void;
  opened: (copy: string, original: string) => void;
  request: (sourcePath: string, document?: SchematicDocument, commit?: string) => Promise<UpgradePreview | undefined>;
};

export function UpgradeDiff({ preview }: { preview: UpgradePreview }) {
  return <section data-testid="upgrade-diff" style={{ overflowWrap: 'anywhere' }}>
    <p>原入口 {preview.entryPath}</p>
    <p>实验根 {preview.rootPath}</p>
    <ul>{preview.changes.map((change, index) => <li key={index}>{change}</li>)}</ul>
    <p>在原工程旁新建独立目录，写入并预检 {preview.files.join('、')}。成功后打开新入口，不覆盖原件，不复制运行记录或原生授权。</p>
  </section>;
}

export function UpgradeCopy({ legacy, sourcePath, document, dirty, busy, original, opened, revert, request }: Props) {
  const [waiting, setWaiting] = useState(false);
  const [snapshot, setSnapshot] = useState<{ preview: UpgradePreview; revision: SchematicDocument }>();
  const [error, setError] = useState('');
  const blocked = legacy && dirty;
  const stale = snapshot && (snapshot.revision !== document || snapshot.preview.rootPath !== sourcePath);
  const close = () => { if (!waiting) { setSnapshot(undefined); setError(''); } };
  const check = async (token?: string) => {
    if (waiting || busy || blocked || stale) return;
    setWaiting(true);
    setError('');
    try {
      const reply = await request(sourcePath, legacy || !dirty ? undefined : document, token);
      if (reply?.path) {
        opened(reply.path, original ?? reply.entryPath);
        setSnapshot(undefined);
      } else if (reply) setSnapshot({ preview: reply, revision: document });
    } catch (e) {
      setError(e instanceof Error ? e.message : '无法生成工程副本。');
      setSnapshot(undefined);
    } finally { setWaiting(false); }
  };
  return <>
    <Tool icon="save" data-testid="upgrade-preview" disabled={blocked || busy || waiting}
      title={blocked ? '升级仅使用原件，请先处理未保存的修改。' : '预览工程副本及依赖，确认后另存并重开。'}
      onClick={() => void check()}>{legacy ? '升级副本' : '另存整套'}</Tool>
    {original && <Tool icon="open" data-testid="upgrade-revert" title={`回到升级前的入口 ${original}`}
      disabled={busy || waiting} onClick={() => revert(original)}>返回原件</Tool>}
    {(waiting || error || snapshot) && <StudioDialog title={legacy ? '升级副本预览' : '另存整套工程'} onClose={close}>
      {snapshot && <UpgradeDiff preview={snapshot.preview} />}
      {waiting && <p role="status">正在核对工程与依赖…</p>}
      {(error || stale) && <p role="alert" data-testid="upgrade-error">{error || '当前修订已变化，请关闭后重新预览。'}</p>}
      <button type="button" data-testid="upgrade-dismiss" disabled={waiting} onClick={close}>取消</button>
      {snapshot && <button type="button" data-testid="upgrade-confirm" disabled={busy || waiting || blocked || !!stale}
        onClick={() => void check(snapshot.preview.token)}>确认另存并打开</button>}
    </StudioDialog>}
  </>;
}
