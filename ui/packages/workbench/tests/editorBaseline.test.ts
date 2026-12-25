import { describe, expect, it } from 'vitest';
import { CommandHistory, computeModelDigest, createAddComponentCommand, createAddConnectionCommand,
  ensureDocumentView, type SchematicDocument } from '@ddea/canvas';
import circuit from '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec?raw';
import { instrumentCommand, scopeSignalIds } from '../src/measurements.js';
import { applyDraftRestore, createInitialWorkbenchState, isWorkbenchDirty, undoWorkbench } from '../src/workbenchState.js';

describe('原理图改造的 V06 基线', () => {
  it('恢复草稿可撤销，原件路径与保存基准不变，撤销不会恢复授权', () => {
    const original = createInitialWorkbenchState('circuit', JSON.parse(circuit));
    original.sourcePath = 'buck_coupled.ddec';
    original.trust.trustGranted = true;
    original.trust.pinnedDigest = original.savedDigest;
    const draft = structuredClone(original.history.present);
    draft.components!.find(c => c.id === 'load')!.value = 15;
    const restored = applyDraftRestore(original, draft);
    expect(restored.sourcePath).toBe(original.sourcePath);
    expect(restored.savedDigest).toBe(original.savedDigest);
    expect(isWorkbenchDirty(restored)).toBe(true);
    expect(restored.trust.trustGranted).toBe(false);
    expect(restored.trust.pinnedDigest).toBeNull();
    const undone = undoWorkbench(restored);
    expect(undone.history.present).toEqual(original.history.present);
    expect(undone.trust.trustGranted).toBe(false);
  });
  it.each([false, true])('电压表跨接输出和地，保存重开不改变功率模型，反向点击 %s', reverse => {
    const doc: SchematicDocument = JSON.parse(circuit);
    const history = new CommandHistory(doc);
    const edit = (cmd: Parameters<typeof instrumentCommand>[1]) =>
      history.pushCommand(instrumentCommand(history.getDocument(), cmd));
    const meter = 'MeasurementProbe_9';
    edit(createAddComponentCommand({ id: meter, type: 'MeasurementProbe' }));
    for (const portId of ['p', 'n']) {
      const a = { instanceId: 'load', portId }, b = { instanceId: meter, portId };
      edit(createAddConnectionCommand(reverse ? { from: b, to: a } : { from: a, to: b }));
    }
    edit(createAddComponentCommand({ id: 'S', type: 'Scope' }));
    edit(createAddConnectionCommand({ from: { instanceId: meter, portId: 'out' }, to: { instanceId: 'S', portId: 'in1' } }));
    const reopened = ensureDocumentView(JSON.parse(JSON.stringify(history.getDocument())));
    expect(computeModelDigest(reopened)).toBe(computeModelDigest(doc));
    expect(scopeSignalIds(reopened, 'S')).toEqual([meter + '.out']);
  });
});
