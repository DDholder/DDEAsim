import { describe, expect, it } from 'vitest';
import { computeModelDigest, decodeEditorGraph, ensureDocumentView, type SchematicDocument } from '@ddea/canvas';
import circuit from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import control from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_pi.ddea?raw';
import { serializeEditorDraft, restoreEditorDraft } from '../src/editorDraft.js';
import { createDemoCircuitDocument, createDemoControlDocument } from '../src/workbenchState.js';
import { driveError } from '../src/buckDrive.js';

function brokenCircuit(): SchematicDocument {
  const doc = ensureDocumentView(JSON.parse(circuit));
  const a = { x: 25, y: 60 }, b = { x: 150, y: 60 };
  doc.view!.openNets = [{
    netId: 'in', pins: [{ key: 'term:Vin.p', point: a }, { key: 'term:Q1.p', point: b }],
    segments: [{ key: 'g1', path: [a, b] }], removed: ['g1'],
  }];
  doc.view!.instruments = {
    components: [{ id: 'VM', type: 'MeasurementProbe' }, { id: 'S', type: 'Scope' }],
    connections: [
      { id: 'VM+', from: { instanceId: 'load', portId: 'p' }, to: { instanceId: 'VM', portId: 'p' } },
      { id: 'VMout', from: { instanceId: 'VM', portId: 'out' }, to: { instanceId: 'S', portId: 'in1' } },
    ],
  };
  doc.view!.wires.VMout = { waypoints: [{ x: 110, y: 88 }], tap: { x: 90, y: 88 } };
  doc.components!.push({ id: 'Rin', type: 'R', value: 2 });
  doc.extension = { keep: [1, false] };
  return doc;
}

describe('独立工程草稿', () => {
  const base: SchematicDocument = JSON.parse(circuit);
  const digest = computeModelDigest(base);
  const text = () => serializeEditorDraft(brokenCircuit(), digest);

  it.each([base, JSON.parse(control), createDemoCircuitDocument(), createDemoControlDocument()])(
    '旧项目与内置样例 $projectId 可无损恢复', doc => {
      const token = computeModelDigest(doc);
      const copy = restoreEditorDraft(serializeEditorDraft(doc, token), doc, token);
      expect(copy).toEqual(JSON.parse(JSON.stringify(doc)));
      expect(copy).not.toBe(doc);
    });

  it('断线、半接电压表、折点和扩展属性均保留，原工程不变，断口继续阻断运行', () => {
    const source = brokenCircuit(), snapshot = structuredClone(source);
    const draft = serializeEditorDraft(source, digest);
    expect(source).toStrictEqual(snapshot);
    expect(computeModelDigest(source)).not.toBe(digest);
    const restored = restoreEditorDraft(draft, base, digest);
    expect(restored).toEqual(JSON.parse(JSON.stringify(snapshot)));
    expect(driveError(restored)).toContain('断开');
    // 未接入的 Rin 还有两个独立端子，直接检查断口两侧成员，避免靠总数判断连通性。
    const pins = decodeEditorGraph(restored).nets.map(n => n.terminals.map(t => t.ownerId + '.' + t.portId));
    expect(pins).toContainEqual(['Vin.p']);
    expect(pins).toContainEqual(['Q1.p']);
    restored.components!.pop();
    expect(source).toStrictEqual(snapshot);
    expect(base).toStrictEqual(JSON.parse(circuit));
  });

  it('拒绝非草稿、未知版本、已变化的基准和伪造的内部工程身份', () => {
    expect(() => restoreEditorDraft(circuit, base, digest)).toThrow('版本');
    expect(() => restoreEditorDraft('{', base, digest)).toThrow('解析');
    expect(() => restoreEditorDraft(text(), base, 'changed')).toThrow('基准工程');
    expect(() => restoreEditorDraft(text(), { ...base, kind: 'control' }, digest)).toThrow('基准工程');
    expect(() => restoreEditorDraft(text(), { ...base, projectId: 'other' }, digest)).toThrow('基准工程');
    const draft = JSON.parse(text());
    expect(() => restoreEditorDraft(JSON.stringify({ ...draft, version: 2 }), base, digest)).toThrow('版本');
    draft.document.projectId = 'other';
    expect(() => restoreEditorDraft(JSON.stringify(draft), base, digest)).toThrow('工程标识');
  });

  it.each(['constructor', 'prototype', '__proto__'])('拒绝任意嵌套层级的危险键 %s', key => {
    const draft = JSON.parse(text());
    draft.document.extension = { [key]: { polluted: 1 } };
    expect(() => restoreEditorDraft(JSON.stringify(draft), base, digest)).toThrow('不安全');
    expect(Object.hasOwn(Object.prototype, 'polluted')).toBe(false);
  });

  it('无效形状、损坏断口和视图夹带原生器件均拒绝恢复', () => {
    const edits: ((doc: SchematicDocument) => void)[] = [
      doc => { doc.ports = {} as never; },
      doc => { doc.components!.push(doc.components![0]); },
      doc => { doc.view!.wires.VMout.waypoints = [null as never]; },
      doc => { doc.view!.gridSize = 0; },
      doc => { doc.view!.viewport.panX = Number.MAX_VALUE; },
      doc => { doc.view!.buckDrive = { gate: 'false' as never }; },
      doc => { doc.view!.openNets![0].removed = ['不存在']; },
      doc => { doc.view!.openNets![0].pins[0].key = 'term:missing.p'; },
      doc => { doc.view!.openNets![0].pins[0].key = 'term:load.p'; },
      doc => { doc.view!.openNets![0].segments[0].path = []; },
      doc => { doc.view!.instruments!.components[0].type = 'Voltage'; },
      doc => { doc.view!.instruments!.components[0].p = 'in'; },
      doc => { doc.view!.instruments!.connections[0].to.instanceId = 'load'; },
    ];
    for (const edit of edits) {
      const draft = JSON.parse(text());
      edit(draft.document);
      expect(() => restoreEditorDraft(JSON.stringify(draft), base, digest)).toThrow('草稿');
    }
    expect(base).toStrictEqual(JSON.parse(circuit));
  });
});
