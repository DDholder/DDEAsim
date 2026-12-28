import { describe, expect, it } from 'vitest';
import { createEmptyDocument, scopeInputCount, type SchematicDocument } from '@ddea/canvas';
import { scopeChannels, scopeSpan } from '../src/scopeSession.js';
import { scopeInputEdit } from '../src/components/ScopeInputs.js';
import { previewSignalBatches, simulateSignals } from '../src/signals.js';
import { instrumentCommand, scopeSignalIds } from '../src/measurements.js';

function model(): SchematicDocument {
  const doc = createEmptyDocument('control', '双示波器');
  doc.components = [
    { id: 'A', type: 'Scope', inputCount: 1 },
    { id: 'B', type: 'Scope', inputCount: 6 },
    { id: 'C', type: 'Scope', inputCount: 2 },
    { id: 't', type: 'Clock' },
    { id: 'k', type: 'Gain', gain: 2 },
    { id: 'other', type: 'Constant', value: 7 },
  ];
  doc.connections = [['t', 'A', 'in1'], ['t', 'k', 'in'], ['k', 'B', 'in6'], ['t', 'B', 'in2'], ['t', 'B', 'in4']]
    .map(([from, to, portId]) => ({ from: { instanceId: from, portId: 'out' }, to: { instanceId: to, portId } }));
  return doc;
}

describe('按接线独立记录和显示', () => {
  it('保留空口编号和重复端口，记录只写一次，不吸收未接入的信号', () => {
    const doc = model();
    expect(scopeChannels(doc, 'A')).toEqual([{ source: 't.out', port: 1, key: 't.out' }]);
    const b = scopeChannels(doc, 'B');
    expect(b.map(c => [c.port, c.source])).toEqual([[2, 't.out'], [4, 't.out'], [6, 'k.out']]);
    expect(new Set(b.map(c => c.key)).size).toBe(3);
    expect(scopeChannels(doc, 'C')).toEqual([]);
    expect(scopeSignalIds(doc)).toEqual(['t.out', 'k.out']);
    expect(simulateSignals(doc).signals.map(s => s.descriptor.id)).toEqual(['t.out', 'k.out']);
  });

  it('缩减端口列出影响，一次命令断开，撤销恢复完整接线', () => {
    const doc = model(), b = doc.components![1];
    const edit = scopeInputEdit(doc, b, 2)!;
    expect(edit.removed.map(x => x.description)).toEqual(['k.out → in6', 't.out → in4']);
    const command = instrumentCommand(doc, edit.command);
    const next = command.apply(doc);
    expect(scopeInputCount(next.components![1])).toBe(2);
    expect(scopeSignalIds(next, 'B')).toEqual(['t.out']);
    expect(scopeSignalIds(next, 'A')).toEqual(['t.out']);
    const original = command.revert(next);
    expect(scopeSignalIds(original, 'B')).toEqual(['t.out', 't.out', 'k.out']);
    expect(scopeInputEdit(doc, b, 0)).toBeUndefined();
    expect(scopeInputEdit(doc, b, 1.5)).toBeUndefined();
  });

  it('分块预演只追加样本，最终与一次求解一致', () => {
    const doc = model();
    const sizes = [];
    let last;
    for (const batch of previewSignalBatches(doc, 1, 0.01, 32)) {
      sizes.push(batch.signals[0].samples.length);
      last = batch;
    }
    expect(sizes).toEqual([32, 64, 96, 101]);
    expect(last).toEqual(simulateSignals(doc, 1, 0.01));
  });

  it('一个视图停留在启动段，另一个保持窗口宽度跟随最新采样', () => {
    const bounds = { minTime: 0, maxTime: 20 };
    const span = { start: 0, end: 4 };
    expect(scopeSpan(bounds, span, false)).toEqual(span);
    expect(scopeSpan(bounds, span, true)).toEqual({ start: 16, end: 20 });
    expect(scopeSpan(bounds, undefined, true)).toEqual({ start: 0, end: 20 });
  });
});
