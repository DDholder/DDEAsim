import { describe, expect, it } from 'vitest';
import { wiredFixture } from './wiredFixture.js';
import { buildCircuitScene } from '../src/circuitScene.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { resolveAllWorldPorts } from '../src/geometry.js';
import { CommandHistory, createMoveNodeCommand } from '../src/history.js';
import { computeModelDigest, createEmptyDocument, ensureDocumentView } from '../src/model.js';
import { planRouteDrag } from '../src/routeEdit.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import { editSegment } from '../src/wireSegments.js';
import type { SchematicDocument } from '../src/types.js';

const scene = (doc: SchematicDocument) => buildCircuitScene(doc, validateCircuitDomain(doc), resolveAllWorldPorts(doc), new Map());

describe('统一路由编辑回归', () => {
  it('移动电容时自由三通沿母线滑动，支路保持直线且往返拖动不积累折弯', () => {
    let doc = wiredFixture();
    const digest = computeModelDigest(doc);
    for (const x of [560, 600, 540, 520, 560, 520]) {
      doc = createMoveNodeCommand('component', 'C1', doc.view!.components.C1, { x, y: 180 }).apply(doc);
      const net = scene(doc).networks.find(n => n.netId === 'out')!;
      expect(net.junctions).toContainEqual({ x, y: 100 });
      const lead = net.branches.find(path => path.some(p => p.x === x && p.y === 146));
      expect(lead).toEqual([{ x, y: 146 }, { x, y: 100 }]);
      expect(computeModelDigest(doc)).toBe(digest);
    }
  });

  it('联动拖动一次提交、一次撤销，保存重开后继续使用相同接点和支路身份', () => {
    const doc = wiredFixture(), initial = scene(doc);
    const conductor = initial.conductors.find(c => c.netId === 'out' && c.path[0].y === 100 && c.path.at(-1)!.y === 100)!;
    const planned = planRouteDrag({ document: doc, ports: resolveAllWorldPorts(doc), scene: initial, paths: new Map() },
      conductor.key, conductor.path, { kind: 'segment', index: 0, target: { x: 490, y: 80 } })!;
    expect(planned.command).toBeDefined();
    const history = new CommandHistory(doc);
    history.pushCommand(planned.command!);
    const saved = JSON.parse(JSON.stringify(history.getDocument()));
    const graph = saved.view.routeGraphs['electrical:out'];
    expect(scene(saved).routeGraphs.get('electrical:out')).toEqual(graph);
    expect(computeModelDigest(saved)).toEqual(computeModelDigest(doc));
    expect(history.getState().undoStack).toHaveLength(1);
    history.undo(); expect(history.getDocument()).toEqual(doc);
    history.redo(); expect(history.getDocument()).toEqual(saved);
  });

  it('数值信号扇出的抽头沿原宿主移动，源、目标和方向不变', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('control'), components: [
      { id: 'S', type: 'Step' }, { id: 'A', type: 'Gain' }, { id: 'B', type: 'Gain' },
    ], connections: [
      { id: '主线', from: { instanceId: 'S', portId: 'out' }, to: { instanceId: 'A', portId: 'in' } },
      { id: '支线', from: { instanceId: 'S', portId: 'out' }, to: { instanceId: 'B', portId: 'in' } },
    ] });
    doc.view!.components = { S: { x: 0, y: 0 }, A: { x: 240, y: 0 }, B: { x: 240, y: 100 } };
    const ports = resolveAllWorldPorts(doc), at = (id: string, port: string) => ports.find(p => p.resolved.ownerId === id && p.resolved.port.portId === port)!.position;
    const tap = { x: 120, y: 0 };
    const parent = [at('S', 'out'), at('A', 'in')], branch = [tap, { x: 120, y: 100 }, at('B', 'in')];
    doc.view!.wires['支线'] = { waypoints: branch, tap };
    const paths = new Map([['主线', parent], ['支线', branch]]);
    const plan = planRouteDrag({ document: doc, ports, paths }, '支线', branch,
      { kind: 'segment', index: 0, target: { x: 140, y: 50 }, grab: { x: 120, y: 50 } })!;
    expect(plan.command).toBeDefined();
    const after = plan.command!.apply(doc);
    expect(after.view!.wires['支线'].tap).toEqual({ x: 140, y: 0 });
    const rebuilt = buildScopeWiring(after, ports, paths);
    expect(rebuilt.junctions.get('支线')).toEqual({ x: 140, y: 0 });
    expect(after.connections).toEqual(doc.connections);
    expect(computeModelDigest(after)).toBe(computeModelDigest(doc));
  });

  it('已断开的网络移动后保留断口，几何路由缓存不能接回模型边', () => {
    const doc = wiredFixture(), network = scene(doc).conductors.find(c => c.netId === 'out')!;
    const opened = editSegment(network.graph, network.key).apply(doc);
    const after = createMoveNodeCommand('component', 'C1', opened.view!.components.C1, { x: 560, y: 180 }).apply(opened);
    expect(after.view!.openNets?.[0].removed).toEqual(opened.view!.openNets?.[0].removed);
    expect(scene(after).gaps.length).toBeGreaterThan(0);
  });
});
