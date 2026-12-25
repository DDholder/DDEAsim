import { describe, expect, it } from 'vitest';
import {
  CommandHistory,
  computeModelDigest,
  createAddComponentCommand,
  createAddConnectionCommand,
  createAddInstanceCommand,
  createAddProbeCommand,
  createBatchCommand,
  createRemoveSelectionCommand,
  createEmptyDocument,
  createMoveNodeCommand,
  createRemoveComponentCommand,
  createRenameProbeCommand,
  createRotateNodeCommand,
  createSetViewportCommand,
  createSetWireWaypointsCommand,
  createUpdateComponentPropsCommand,
  createUpdateOverridesCommand,
  stripView,
} from '../src/index.js';

describe('编辑事务与历史快照', () => {
  it('混合批次失败或无操作时历史、重做和修订保持不变，重做不重放副作用', () => {
    const history = new CommandHistory(createEmptyDocument('circuit'));
    let executions = 0;
    const add = createAddComponentCommand({ id: 'R', type: 'R' });
    const batch = createBatchCommand('放置并设置参数', [add, {
      ...createUpdateComponentPropsCommand('R', { value: 12 }),
      apply(doc) {
        executions++;
        return createUpdateComponentPropsCommand('R', { value: 12 }).apply(doc);
      },
    }]);
    history.pushCommand(batch);
    const after = history.getDocument();
    expect(history.getState().undoStack).toHaveLength(1);
    history.undo();
    const before = history.getState();
    expect(() => history.pushCommand(createBatchCommand('操作中断', [add, {
      ...add, apply() { throw new Error('端子冲突'); },
    }]))).toThrow('端子冲突');
    history.pushCommand(createRemoveComponentCommand('未放置'));
    expect(history.getState()).toBe(before);
    expect(history.getDocument().components).toEqual([]);
    history.redo();
    expect(history.getDocument()).toBe(after);
    expect(executions).toBe(1);
    expect(history.getModelRevision()).toBe(3);
  });

  it('一次删除混合选区，未命名连线的折点随原端点保留，撤销恢复整组', () => {
    const doc = createEmptyDocument('circuit');
    doc.components = ['A','B','C','D'].map(id => ({ id, type: 'R' }));
    doc.connections = ['A','B','C'].map(instanceId => ({
      from: { instanceId, portId: 'p' }, to: { instanceId: 'D', portId: 'n' },
    }));
    doc.view!.wires['C:p->D:n#2'] = { waypoints: [{ x: 7, y: 9 }] };
    doc.view!.wires['A:p->D:n#0'] = { waypoints: [{ x: 1, y: 2 }] };
    const history = new CommandHistory(doc);
    const initial = history.getDocument();
    history.pushCommand(createRemoveSelectionCommand(['A', 'A'], ['B:p->D:n#1']));
    expect(history.getDocument().view!.wires).toEqual({ 'C:p->D:n#0': { waypoints: [{ x: 7, y: 9 }] } });
    expect(history.getDocument().connections).toEqual([doc.connections[2]]);
    history.undo();
    expect(history.getDocument()).toEqual(initial);
    history.pushCommand(createRemoveComponentCommand('D'));
    expect(history.canRedo()).toBe(false);
  });
});

describe('model & CommandHistory: view-only vs model separation and undo/redo', () => {
  it('keeps structural model digest completely invariant across view-only edits', () => {
    const base = createEmptyDocument('circuit', 'buck-view-test');
    const history = new CommandHistory(base);

    // Add R1 and R2 (model edits)
    const addR1 = history.pushCommand(
      createAddComponentCommand(
        { id: 'R1', type: 'R', value: 12 },
        { x: 100, y: 100, rotation: 0 },
      ),
    );
    expect(addR1.modelChanged).toBe(true);
    expect(history.getModelRevision()).toBe(1);

    history.pushCommand(
      createAddComponentCommand(
        { id: 'R2', type: 'R', value: 6 },
        { x: 300, y: 100, rotation: 0 },
      ),
    );
    history.pushCommand(
      createAddConnectionCommand({
        id: 'w1',
        from: { instanceId: 'R1', portId: 'n' },
        to: { instanceId: 'R2', portId: 'p' },
      }),
    );
    expect(history.getModelRevision()).toBe(3);

    const modelDigestBeforeView = computeModelDigest(history.getDocument());
    const modelRevisionBeforeView = history.getModelRevision();

    // Perform view-only edits: move, rotate, pan/zoom, wire waypoints
    const moveRes = history.pushCommand(
      createMoveNodeCommand('component', 'R1', { x: 100, y: 100, rotation: 0 }, { x: 220, y: 180, rotation: 0 }),
    );
    expect(moveRes.modelChanged).toBe(false);

    const rotRes = history.pushCommand(createRotateNodeCommand('component', 'R1', 90));
    expect(rotRes.modelChanged).toBe(false);

    const panRes = history.pushCommand(
      createSetViewportCommand({ panX: 0, panY: 0, zoom: 1 }, { panX: -120, panY: 45, zoom: 1.5 }),
    );
    expect(panRes.modelChanged).toBe(false);

    const wireRes = history.pushCommand(
      createSetWireWaypointsCommand('w1', [], [
        { x: 220, y: 180 },
        { x: 260, y: 180 },
        { x: 260, y: 100 },
        { x: 300, y: 100 },
      ]),
    );
    expect(wireRes.modelChanged).toBe(false);

    expect(history.getModelRevision()).toBe(modelRevisionBeforeView);
    expect(computeModelDigest(history.getDocument())).toBe(modelDigestBeforeView);
    expect(stripView(history.getDocument())).not.toHaveProperty('view');

    // Undo a view edit -> modelChanged remains false, digest unchanged
    const undoWire = history.undo();
    expect(undoWire.modelChanged).toBe(false);
    expect(history.getModelRevision()).toBe(modelRevisionBeforeView);
    expect(computeModelDigest(history.getDocument())).toBe(modelDigestBeforeView);

    // Model property edit -> changes digest and increments modelRevision
    const propRes = history.pushCommand(createUpdateComponentPropsCommand('R1', { value: 24 }));
    expect(propRes.modelChanged).toBe(true);
    expect(history.getModelRevision()).toBe(modelRevisionBeforeView + 1);
    expect(computeModelDigest(history.getDocument())).not.toBe(modelDigestBeforeView);
  });

  it('supports undo/redo across component removal (restoring wires & placements) and coalesced drags', () => {
    const doc = createEmptyDocument('control', 'pi-loop');
    const history = new CommandHistory(doc);

    expect(history.canUndo()).toBe(false);
    expect(history.canRedo()).toBe(false);

    history.pushCommand(
      createAddComponentCommand({ id: 'G1', type: 'Gain', gain: 2 }, { x: 100, y: 100, rotation: 0 }),
    );
    history.pushCommand(
      createAddComponentCommand({ id: 'PI1', type: 'PI', kp: 0.01, ki: 10 }, { x: 300, y: 100, rotation: 0 }),
    );
    history.pushCommand(
      createAddConnectionCommand({
        id: 'c1',
        from: { instanceId: 'G1', portId: 'out' },
        to: { instanceId: 'PI1', portId: 'in' },
      }),
    );

    // Coalesce multiple drag steps under the same mergeKey into a single undo entry
    history.pushCommand(
      createMoveNodeCommand('component', 'G1', { x: 100, y: 100, rotation: 0 }, { x: 120, y: 100, rotation: 0 }, 'drag-g1'),
    );
    history.pushCommand(
      createMoveNodeCommand('component', 'G1', { x: 120, y: 100, rotation: 0 }, { x: 160, y: 140, rotation: 0 }, 'drag-g1'),
    );

    expect(history.getDocument().view?.components.G1).toEqual({ x: 160, y: 140, rotation: 0 });
    history.undo();
    expect(history.getDocument().view?.components.G1).toEqual({ x: 100, y: 100, rotation: 0 });
    history.redo();
    expect(history.getDocument().view?.components.G1).toEqual({ x: 160, y: 140, rotation: 0 });

    // Remove G1 -> cascades connection c1; undo restores both G1 and c1
    const rem = history.pushCommand(createRemoveComponentCommand('G1'));
    expect(rem.modelChanged).toBe(true);
    expect(history.getDocument().components).toHaveLength(1);
    expect(history.getDocument().connections).toHaveLength(0);

    const undoRem = history.undo();
    expect(undoRem.modelChanged).toBe(true);
    expect(history.getDocument().components).toHaveLength(2);
    expect(history.getDocument().connections).toHaveLength(1);
    expect(history.getDocument().view?.components.G1).toEqual({ x: 160, y: 140, rotation: 0 });

    // Redo removal
    history.redo();
    expect(history.getDocument().components).toHaveLength(1);
    expect(history.canRedo()).toBe(false);
  });

  it('tracks instance overrides and probe renames as model edits with undo/redo', () => {
    const doc = createEmptyDocument('circuit', 'top');
    const history = new CommandHistory(doc);

    history.pushCommand(
      createAddInstanceCommand(
        {
          instanceId: 'ctrl_pi',
          targetProjectId: 'buck-pi',
          relativePath: 'buck_pi.ddea',
          interfaceVersion: '1.0',
          fidelity: 'L1',
          overrides: { kp: 0.01 },
        },
        { x: 240, y: 200, rotation: 0 },
      ),
    );
    history.pushCommand(
      createAddProbeCommand({
        probeId: 'p_vout',
        name: 'Output Voltage',
        unit: 'V',
        dtype: 'double',
      }),
    );

    const d1 = computeModelDigest(history.getDocument());
    history.pushCommand(createUpdateOverridesCommand('ctrl_pi', { kp: 0.05, ki: 20 }, 'L0'));
    expect(history.getDocument().instances?.[0].overrides).toEqual({ kp: 0.05, ki: 20 });
    expect(history.getDocument().instances?.[0].fidelity).toBe('L0');
    expect(computeModelDigest(history.getDocument())).not.toBe(d1);

    history.pushCommand(createRenameProbeCommand('p_vout', 'Buck Vout'));
    expect(history.getDocument().probes?.[0].name).toBe('Buck Vout');

    history.undo();
    expect(history.getDocument().probes?.[0].name).toBe('Output Voltage');
    history.undo();
    expect(history.getDocument().instances?.[0].overrides).toEqual({ kp: 0.01 });
    expect(history.getDocument().instances?.[0].fidelity).toBe('L1');
  });
});
