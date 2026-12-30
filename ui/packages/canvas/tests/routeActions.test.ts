import { describe, expect, it } from 'vitest';
import { buildCircuitScene } from '../src/circuitScene.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { resolveAllWorldPorts } from '../src/geometry.js';
import { CommandHistory } from '../src/history.js';
import { computeModelDigest, createEmptyDocument, ensureDocumentView } from '../src/model.js';
import { captureRouteGraphs, withGraphs } from '../src/routeEdit.js';
import { planRouteAction } from '../src/routeOptimize.js';
import { routeGraphWirePaths } from '../src/routeGraph.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import { removeSignalConnections } from '../src/signalSegments.js';
import { editSegment } from '../src/wireSegments.js';
import type { SchematicDocument } from '../src/types.js';
import { wiredFixture } from './wiredFixture.js';

const p = (x: number, y: number) => ({ x, y });
const context = (document: SchematicDocument) => {
  const ports = resolveAllWorldPorts(document);
  const paths = new Map(Object.entries(document.view!.wires).map(([id, w]) => [id, w.waypoints]));
  const scene = document.kind === 'circuit' ? buildCircuitScene(document, validateCircuitDomain(document), ports, paths) : undefined;
  return { document, ports, paths, scene };
};

function fanout(targets = ['A']) {
  const document = ensureDocumentView({ ...createEmptyDocument('control'),
    components: [{ id: 'S', type: 'Step' }, ...targets.map(id => ({ id, type: 'Gain' }))],
    connections: targets.map(id => ({ id, from: { instanceId: 'S', portId: 'out' }, to: { instanceId: id, portId: 'in' } })),
  });
  document.view!.components = { S: p(0, 0), A: p(420, 0), B: p(340, 140), C: p(380, 280) };
  const ports = resolveAllWorldPorts(document);
  const pin = (id: string) => ports.find(port => port.resolved.ownerId === id && port.resolved.port.portId === (id === 'S' ? 'out' : 'in'))!.position;
  return { document, pin };
}

function lifted() {
  const { document, pin } = fanout();
  const start = pin('S'), end = pin('A');
  document.view!.wires.A = { waypoints: [start, p(100, 0), p(100, -80), p(150, -80), p(150, -82),
    p(152, -82), p(152, -80), p(300, -80), p(300, 0), end] };
  const graphs = captureRouteGraphs(context(document));
  const graph = graphs.get('signal:S:out')!;
  graph.edges[0].manualAxes = [{ axis: 'y', value: -80 }];
  return { doc: withGraphs(document, graphs), start, end };
}

describe('主动走线操作的范围、预览和事务', () => {
  it.each(['wire', 'network', 'sheet'] as const)('A01 整理 %s 只清除自动小台阶，二次整理没有空命令', scope => {
    const { doc } = lifted(), initial = JSON.stringify(doc);
    const plan = planRouteAction(context(doc), 'tidy', scope, 'A');
    const next = plan.command!.apply(doc);
    expect(JSON.stringify(doc)).toBe(initial);
    const path = next.view!.wires.A.waypoints;
    expect(path.some(pt => pt.y === -80)).toBe(true);
    expect(path.some(pt => pt.y === -82)).toBe(false);
    expect(planRouteAction(context(next), 'tidy', scope, 'A').command).toBeUndefined();
    const history = new CommandHistory(doc);
    history.pushCommand(plan.command!);
    expect(history.getDocument()).toEqual(next);
    expect(history.getModelRevision()).toBe(0);
    history.undo();
    expect(history.getDocument()).toEqual(doc);
  });

  it('A02 重新布线可取消抬起的通道，保存重开后仍为直线', () => {
    const { doc, start, end } = lifted();
    const next = planRouteAction(context(doc), 'reroute', 'network', 'A').command!.apply(doc);
    expect(next.view!.wires.A.waypoints).toEqual([start, end]);
    expect(computeModelDigest(next)).toBe(computeModelDigest(doc));
    const graph = captureRouteGraphs(context(JSON.parse(JSON.stringify(next)))).get('signal:S:out')!;
    expect(routeGraphWirePaths(graph).get('A')).toEqual([start, end]);
  });

  it('A02/S01 重新选主干后按新归属删除 B、C，单删末支则保留其它目标', () => {
    const { document, pin } = fanout(['A', 'B', 'C']);
    const start = pin('S');
    document.view!.wires.A = { waypoints: [start, pin('A')] };
    for (const id of ['B', 'C']) {
      const end = pin(id), x = id === 'B' ? 100 : 220;
      document.view!.wires[id] = { waypoints: [start, p(x, 0), p(x, end.y), end] };
    }
    const plan = planRouteAction(context(document), 'reroute', 'sheet');
    expect(plan.branches.join('')).toContain('B.in、C.in');
    const next = JSON.parse(JSON.stringify(plan.command!.apply(document)));
    const { ports, paths } = context(next);
    const { signalSegments } = buildScopeWiring(next, ports, paths);
    const parts = [...signalSegments.values()];
    const trunk = parts.find(s => s.wireIds.sort().join() === 'B,C' && s.path[0].x === s.path.at(-1)!.x)!;
    expect(trunk).toBeDefined();
    const cmd = removeSignalConnections(signalSegments, trunk.wireIds);
    const cut = cmd.apply(next);
    expect(cut.connections).toEqual([document.connections![0]]);
    expect(cmd.revert(cut)).toEqual(next);
    const branch = parts.find(s => s.wireIds.join() === 'B')!;
    expect(removeSignalConnections(signalSegments, branch.wireIds).apply(next).connections)
      .toEqual([document.connections![0], document.connections![2]]);
    expect(plan.command!.revert(next)).toEqual(document);
  });

  it('A02 原先共用一段竖干的两个接收端改为各自直落，预览列出归属差异', () => {
    const { document, pin } = fanout(['A', 'B', 'C']);
    // 横向间距 150 大于竖向距离 142，各自直落比共用竖干后沿接收端边界横走更短。
    document.view!.components.B = { ...p(180, 190), rotation: 90 };
    document.view!.components.C = { ...p(330, 190), rotation: 90 };
    const ports = resolveAllWorldPorts(document), start = pin('S');
    document.view!.wires.A = { waypoints: [start, pin('A')] };
    for (const id of ['B', 'C']) {
      const end = ports.find(pt => pt.resolved.ownerId === id && pt.resolved.port.portId === 'in')!.position;
      document.view!.wires[id] = { waypoints: [start, p(120, 0), p(120, 130), p(end.x, 130), end] };
    }
    const before = captureRouteGraphs(context(document)).get('signal:S:out')!;
    expect(before.edges.some(e => e.wireIds?.length === 2 && e.wireIds.includes('B') && e.wireIds.includes('C') &&
      e.path.some((a, i) => a.x === 120 && e.path[i + 1]?.x === a.x && e.path[i + 1].y !== a.y))).toBe(true);
    const plan = planRouteAction(context(document), 'reroute', 'sheet');
    expect(plan.branches.join('')).toContain('B.in、C.in');
    expect(plan.branches.join('')).toContain('A.in、C.in');
    const after = plan.command!.apply(document);
    const graph = after.view!.routeGraphs!['signal:S:out'];
    expect(graph.edges.filter(e => e.wireIds?.length === 2 && e.wireIds.includes('B') && e.wireIds.includes('C'))).toEqual([]);
    for (const id of ['B', 'C']) {
      const path = after.view!.wires[id].waypoints;
      const end = path.at(-1)!;
      expect(path.at(-2)).toEqual(p(end.x, 0));
      expect(path.slice(0, -1).every(pt => pt.y === 0)).toBe(true);
    }
    expect(plan.command!.revert(after)).toEqual(document);
  });

  it('重布一条支路时不动旁路，整图重布也不接回已经剪开的导体', () => {
    const { document, pin } = fanout(['A', 'B']);
    document.view!.wires.A = { waypoints: [pin('S'), pin('A')] };
    document.view!.wires.B = { tap: p(180, 0), waypoints: [p(180, 0), p(180, 70), p(230, 70), p(230, 140), pin('B')] };
    const branch = planRouteAction(context(document), 'reroute', 'wire', 'B');
    const after = branch.command!.apply(document);
    expect(after.view!.wires.A).toEqual(document.view!.wires.A);
    expect(after.view!.wires.B.tap).toEqual(p(180, 0));
    const doc = wiredFixture(), scene = context(doc).scene!;
    const edge = scene.conductors.find(c => c.netId === 'out')!;
    const cut = editSegment(edge.graph, edge.key).apply(doc);
    const result = planRouteAction(context(cut), 'reroute', 'sheet');
    const rerouted = result.command?.apply(cut) ?? cut;
    expect(rerouted.view!.openNets).toEqual(cut.view!.openNets);
    expect(context(rerouted).scene!.gaps).toEqual(context(cut).scene!.gaps);
  });
});
