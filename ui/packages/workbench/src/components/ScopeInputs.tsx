import { useState } from 'react';
import { MAX_SCOPE_INPUTS, scopeInputCount, createBatchCommand, createRemoveConnectionCommand,
  createUpdateComponentPropsCommand, type CanvasCommand, type ComponentDecl, type SchematicDocument } from '@ddea/canvas';
import { endpointId } from '../signals.js';

export function scopeInputEdit(diagram: SchematicDocument, part: ComponentDecl, count: number) {
  if (!Number.isInteger(count) || count < 1 || count > MAX_SCOPE_INPUTS) return;
  const removed = (diagram.connections ?? []).flatMap((wire, index) =>
    endpointId(wire.to) === part.id && Number(wire.to.portId.slice(2)) > count
      ? [{ index, description: `${endpointId(wire.from)}.${wire.from.portId} → ${wire.to.portId}` }] : []);
  const command = createBatchCommand('调整示波器输入端口', [
    ...removed.slice().reverse().map(({ index }) => createRemoveConnectionCommand(index)),
    createUpdateComponentPropsCommand(part.id, { inputCount: count,
      ...(part.ports && { ports: part.ports.filter(p => Number(p.portId.slice(2)) <= count) }) }),
  ]);
  return { removed, command };
}

export function ScopeInputs({ diagram, part, disabled, execute }: {
  diagram: SchematicDocument; part: ComponentDecl; disabled: boolean; execute: (cmd: CanvasCommand) => unknown;
}) {
  const current = scopeInputCount(part);
  const [value, setValue] = useState(String(current));
  const count = Number(value);
  const edit = scopeInputEdit(diagram, part, count);
  return <section className="inspector-section" data-testid="scope-inputs">
    <label className="inspector-kv">输入端口数
      <input type="number" className="a3-input" min={1} max={MAX_SCOPE_INPUTS} disabled={disabled}
        data-testid="scope-input-count" value={value} onChange={e => setValue(e.target.value)} />
    </label>
    {!edit && <div role="alert">请输入 1 至 {MAX_SCOPE_INPUTS} 的整数。</div>}
    {!!edit?.removed.length && <div role="alert" className="sev-error">将断开以下接线，可一次撤销
      {edit.removed.map(item => <div key={item.index}>{item.description}</div>)}</div>}
    <button type="button" className="btn" data-testid="scope-input-apply"
      disabled={disabled || !edit || current === count} onClick={() => edit && execute(edit.command)}>
      {edit?.removed.length ? '确认断开并应用' : '应用端口数'}</button>
    {current !== count && <button type="button" className="btn" onClick={() => setValue(String(current))}>取消</button>}
  </section>;
}
