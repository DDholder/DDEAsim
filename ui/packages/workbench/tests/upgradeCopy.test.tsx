/// <reference types="vite/client" />
import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import rootSource from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { decodeUpgrade } from '../src/bridge.js';
import { UpgradeCopy, UpgradeDiff } from '../src/components/UpgradeCopy.js';

const document = JSON.parse(rootSource);
const props = {
  document, sourcePath: 'buck_coupled.ddec', legacy: true, busy: false, dirty: false,
  opened: vi.fn(), revert: vi.fn(), request: vi.fn(),
};
const preview = {
  entryPath: 'buck_control_entry.ddea', rootPath: props.sourcePath, token: 'root1',
  changes: ['保留实际控制周期 0.00001 s', '旧 p_duty 改为 duty 输出'],
  files: ['buck_control_entry.ddea', 'buck_coupled.ddec', 'buck_pi.ddea', 'buck-model.json'],
};

describe('升级独立副本', () => {
  it('预览展示原入口、实验根、探针与控制周期差异及闭合依赖', () => {
    const html = renderToStaticMarkup(<UpgradeDiff preview={decodeUpgrade(preview, props.sourcePath)} />);
    for (const item of [...preview.files, ...preview.changes, '不覆盖原件', '不复制运行记录或原生授权']) expect(html).toContain(item);
  });
  it('旧版待保存与运行中禁用升级，允许在副本上另存或返回原件', () => {
    expect(renderToStaticMarkup(<UpgradeCopy {...props} />)).toContain('升级副本');
    expect(renderToStaticMarkup(<UpgradeCopy {...props} dirty />)).toContain('disabled=""');
    expect(renderToStaticMarkup(<UpgradeCopy {...props} busy />)).toContain('disabled=""');
    const html = renderToStaticMarkup(<UpgradeCopy {...props} legacy={false} original={preview.entryPath} dirty />);
    expect(html).toContain('另存整套');
    expect(html).toContain('返回原件');
    expect(html).toContain(preview.entryPath);
    expect(html).not.toContain('disabled=""');
  });
  it('确认要求同一预览及新的独立入口，过期或错根响应不可作为成功', () => {
    const copied = { ...preview, path: 'copy/buck_control_entry.ddea' };
    expect(decodeUpgrade(copied, props.sourcePath, preview.token)).toEqual(copied);
    expect(() => decodeUpgrade(preview, props.sourcePath, preview.token)).toThrow();
    expect(() => decodeUpgrade(preview, 'other.ddec')).toThrow();
    expect(() => decodeUpgrade(copied, props.sourcePath, 'old')).toThrow();
    expect(() => decodeUpgrade({ ...copied, path: preview.entryPath }, props.sourcePath, preview.token)).toThrow();
  });
});
