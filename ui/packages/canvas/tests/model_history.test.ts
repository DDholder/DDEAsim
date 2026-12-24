import { describe, expect, it } from 'vitest';
import {
  CommandHistory,
  computeModelDigest,
  createAddComponentCommand,
  createAddConnectionCommand,
  createAddInstanceCommand,
  createAddProbeCommand,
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
