import type { ReactElement } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { insertMeter, measurementChoices } from '../src/autoMeasurement.js';
import { buildCircuitScene, frozenWireGraph } from '../src/circuitScene.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { decodeEditorGraph, editCanvasSegment } from '../src/editorGraph.js';
import { findWorldPortForEndpoint, getDocumentObstacleRects, nearestPath, resolveAllWorldPorts } from '../src/geometry.js';
import { CommandHistory, createSetWireLayoutCommand } from '../src/history.js';
import { computeModelDigest, createEmptyDocument, ensureDocumentView, getConnectionId, stripView } from '../src/model.js';
import { routeClear } from '../src/routeGeometry.js';
import { buildRouteGraph, matchesRouteGraph } from '../src/routeGraph.js';
import { planRouteAction } from '../src/routeOptimize.js';
import { routeOrthogonalWire } from '../src/routing.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import { SchematicCanvas } from '../src/SchematicCanvas.js';
import { removeSignalConnections } from '../src/signalSegments.js';
import type { SchematicDocument } from '../src/types.js';
import { editSegment, splitGraph, validWireGraph, type WireGraph } from '../src/wireSegments.js';

const p = (x: number, y: number) => ({ x, y });
const source = { instanceId: 'S', portId: 'out' };
const sink = (instanceId: string) => ({ instanceId, portId: 'in' });
const effects: (() => void)[] = [];
vi.mock('react', async importOriginal => ({
  ...await importOriginal<typeof import('react')>(),
  useMemo: (create: () => unknown) => create(),
  useRef: (current: unknown) => ({ current }),
  useState: (initial: unknown) => [initial, vi.fn()],
  useEffect: (effect: () => void) => effects.push(effect),
}));
afterEach(() => {
  effects.length = 0;
  vi.unstubAllGlobals();
});

function fanOut(taps = true) {
  const doc = ensureDocumentView({ ...createEmptyDocument('control'),
    components: [{ id: 'S', type: 'Step' }, ...['A', 'B', 'C'].map(id => ({ id, type: 'Gain' }))],
    connections: ['A', 'B', 'C'].map(id => ({ id, from: source, to: sink(id) })),
  });
  doc.view!.components = { S: p(0, 0), A: p(300, 0), B: p(300, 100), C: p(300, 200) };
  const ports = resolveAllWorldPorts(doc);
  const pin = (id: string) => ports.find(port => port.resolved.ownerId === id && port.resolved.port.portId === (id === 'S' ? 'out' : 'in'))!.position;
  const t = p(100, 0), u = p(100, 70);
  doc.view!.wires = {
    A: { waypoints: [pin('S'), pin('A')] },
    B: { ...(taps && { tap: t }), waypoints: [...(taps ? [] : [pin('S')]), t, p(100, 100), pin('B')] },
    C: { ...(taps && { tap: u }), waypoints: [...(taps ? [] : [pin('S'), t]), u, p(150, 70), p(150, 200), pin('C')] },
  };
  return doc;
}

function signals(doc: SchematicDocument) {
  const paths = new Map(doc.connections!.map((c, i) => {
    const key = getConnectionId(c, i);
    return [key, doc.view!.wires[key].waypoints] as const;
  }));
  return buildScopeWiring(doc, resolveAllWorldPorts(doc), paths);
}

describe('信号扇出按实际经过的线段选中和删除', () => {
  it('画布按点击的实际线段预告目标，按 Delete 只提交一次，撤销恢复原有抽头', () => {
    const doc = fanOut();
    doc.view!.viewport = { panX: 25, panY: 30, zoom: 1 };
    const history = new CommandHistory(doc);
    let selectedIds: string[] = [];
    const draw = () => {
      const dataset: Record<string, string> = {};
      const root = SchematicCanvas({ document: doc, selectedIds, onSelectionChange: ids => { selectedIds = ids; },
        onExecuteCommand: command => { history.pushCommand(command); } }) as ReactElement<React.HTMLProps<HTMLDivElement>>;
      const children = root.props.children as ReactElement<{ 'data-testid'?: string }>[];
      const canvas = children.find(c => c?.props?.['data-testid'] === 'schematic-canvas')!.props as React.ComponentPropsWithRef<'canvas'>;
      const surface = {
        dataset, focus: vi.fn(), setPointerCapture: vi.fn(), releasePointerCapture: vi.fn(),
        getBoundingClientRect: () => ({ left: 0, top: 0, width: 800, height: 500 }),
        getContext: () => new Proxy({ measureText: () => ({ width: 10 }) }, {
          get: (obj, key) => Reflect.get(obj, key) ?? (() => {}),
        }),
      };
      Object.assign(canvas.ref!, { current: surface });
      Object.assign(root.props.ref!, { current: surface });
      vi.stubGlobal('requestAnimationFrame', (f: () => void) => f());
      vi.stubGlobal('ResizeObserver', class { observe() {} });
      effects.splice(0).forEach(f => f());
      return { dataset, canvas, surface, root };
    };
    const before = draw();
    before.canvas.onPointerDown!({ currentTarget: before.surface, pointerId: 1, button: 0, clientX: 125, clientY: 65
    } as unknown as React.PointerEvent<HTMLCanvasElement>);
    expect(selectedIds).toHaveLength(1);
    const preview = draw();
    expect(JSON.parse(preview.dataset.selectedSignalConnections)).toEqual(['B', 'C']);
    preview.root.props.onKeyDown!({ key: 'Delete', preventDefault: vi.fn(), currentTarget: { ownerDocument: { querySelector: () => null } }
    } as unknown as React.KeyboardEvent<HTMLDivElement>);
    expect(history.getDocument().connections).toEqual([doc.connections![0]]);
    expect(history.getState().undoStack).toHaveLength(1);
    history.undo();
    expect(history.getDocument()).toEqual(doc);
  });

  it.each([true, false])('主干、多级支线和末梢命中各自的目标，抽头布局 %s', taps => {
    const doc = fanOut(taps), { signalSegments, signalJunctions } = signals(doc);
    const at = (x: number, y: number) => nearestPath(signalSegments.values(), p(x, y), 0)!.target;
    expect(at(70, 0).wireIds).toEqual(['A', 'B', 'C']);
    expect(at(100, 35).wireIds).toEqual(['B', 'C']);
    expect(at(220, 100).wireIds).toEqual(['B']);
    expect(at(220, 200).wireIds).toEqual(['C']);
    expect(signalJunctions.map(j => j.point)).toEqual(expect.arrayContaining([p(100, 0), p(100, 70)]));
    const history = new CommandHistory(doc);
    history.pushCommand(removeSignalConnections(signalSegments, at(100, 35).wireIds));
    const after = history.getDocument();
    expect(after.connections).toEqual([doc.connections![0]]);
    expect(signals(after).signalSegments.size).toBeGreaterThan(0);
    expect(history.getState().undoStack).toHaveLength(1);
    history.undo();
    expect(history.getDocument()).toEqual(doc);
    history.redo();
    expect(history.getDocument()).toEqual(after);
    const all = removeSignalConnections(signalSegments, at(70, 0).wireIds).apply(doc);
    expect(all.connections).toEqual([]);
    expect(signals(all).signalSegments.size).toBe(0);
    expect(all.view!.routeGraphs).toEqual({});
  });

  it('先画的末支删除后，依附于它的支线仍从原输出经过共享主干，保存重开后再删仍可定位', () => {
    const doc = fanOut(), first = signals(doc);
    const ids = nearestPath(first.signalSegments.values(), p(210, 0), 0)!.target.wireIds;
    expect(ids).toEqual(['A']);
    const after = removeSignalConnections(first.signalSegments, ids).apply(doc);
    const reopened = signals(JSON.parse(JSON.stringify(after)));
    const graph = reopened.routeGraphs.get('signal:S:out')!;
    expect(graph).toEqual(after.view!.routeGraphs![graph.key]);
    expect(matchesRouteGraph(graph, graph.signature, graph.pins)).toBe(true);
    expect(nearestPath(reopened.signalSegments.values(), p(70, 0), 0)!.target.wireIds).toEqual(['B', 'C']);
    expect(nearestPath(reopened.signalSegments.values(), p(200, 100), 0)!.target.wireIds).toEqual(['B']);
    expect(nearestPath(reopened.signalSegments.values(), p(200, 200), 0)!.target.wireIds).toEqual(['C']);
    expect(after.view!.wires.C.tap).toEqual(doc.view!.wires.C.tap);
    const withoutLast = removeSignalConnections(first.signalSegments, ['C']).apply(doc);
    expect(withoutLast.view!.wires.B.tap).toEqual(doc.view!.wires.B.tap);
  });
});

function circuitContext(document: SchematicDocument) {
  const ports = resolveAllWorldPorts(document), obstacles = getDocumentObstacleRects(document);
  const paths = new Map(document.connections!.map((wire, i) => {
    const id = getConnectionId(wire, i);
    const a = findWorldPortForEndpoint(ports, wire.from)!, b = findWorldPortForEndpoint(ports, wire.to)!;
    return [id, document.view!.wires[id]?.waypoints ?? routeOrthogonalWire({
      start: a.position, end: b.position, startSide: a.side, endSide: b.side, obstacles,
    })] as const;
  }));
  const scene = buildCircuitScene(document, validateCircuitDomain(document), ports, paths);
  return { document, ports, paths, scene };
}

describe('断线与串表共用导体连通关系', () => {
  it.each([false, true])('S02 先重布再给 R 串表，整页重布和重开仍保留极性、示波器和旁支 R2，反向 %s', reverse => {
    const pin = (instanceId: string, portId = 'p') => ({ instanceId, portId });
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: [
        { id: 'V', type: 'Voltage', p: 'bus', n: '0', value: 12 },
        ...['R', 'R2'].map(id => ({ id, type: 'R', p: 'bus', n: '0', value: 6 })),
        { id: 'S', type: 'Scope', inputCount: 2 },
      ],
      connections: ['R', 'R2'].map(id => ({ id, from: pin('V'), to: pin(id) })),
    });
    doc.view!.components = { V: p(40, 200), R: p(500, 100), R2: p(300, 240), S: p(620, 300) };
    const ports = resolveAllWorldPorts(doc);
    const at = (id: string) => findWorldPortForEndpoint(ports, pin(id))!.position;
    const trunk = [at('V'), p(at('V').x, 100), p(160, 100)];
    doc.view!.wires = {
      R: { waypoints: [...trunk, p(160, -80), p(350, -80), p(350, 100), at('R')] },
      R2: { waypoints: [...trunk, p(160, 240), at('R2')] },
    };
    const reroute = (before: SchematicDocument, affected: string) => {
      const digest = computeModelDigest(before), model = structuredClone(stripView(before));
      const plan = planRouteAction(circuitContext(before), 'reroute', 'sheet');
      expect(plan.changed).toContain(affected);
      const next = plan.command!.apply(before);
      expect(computeModelDigest(next)).toBe(digest);
      expect(stripView(next)).toEqual(model);
      expect(plan.command!.revert(next)).toEqual(before);
      return next;
    };
    const routed = reroute(doc, 'bus');
    const graph = circuitContext(routed).scene.conductors.find(c => c.netId === 'bus')!.graph;
    const pickup = { graph, keys: graph.segments.map(s => s.key), tap: p(340, 100), scope: pin('S', 'in2') };
    const branch = measurementChoices(routed, pickup).branches.find(b => b.label.endsWith('→ R.p'))!;
    const segment = graph.segments.find(s => s.key === branch.key)!;
    pickup.tap = nearestPath([segment], pickup.tap)!.tap;
    const metered = insertMeter(routed, pickup, { type: 'Ammeter', reverse, branch: branch.key }).apply(routed);
    const loadNet = metered.components!.find(c => c.id === 'R')!.p!;
    expect(loadNet).not.toBe('bus');
    // 抬高负载侧引线，要求第二次重布确实改变表所在电网，避免跳过该网也能通过。
    const lead = metered.connections!.find(c => c.from.instanceId === 'R' && c.to.instanceId === 'Ammeter_1')!;
    const ends = resolveAllWorldPorts(metered);
    const a = findWorldPortForEndpoint(ends, lead.from)!.position, b = findWorldPortForEndpoint(ends, lead.to)!.position;
    const lifted = createSetWireLayoutCommand(lead.id!, metered.view!.wires[lead.id!], {
      waypoints: [a, p(a.x - 20, a.y), p(a.x - 20, -100), p(b.x + 20, -100), p(b.x + 20, b.y), b],
    }).apply(metered);
    const next = reroute(lifted, loadNet);
    for (const current of [metered, lifted, next, JSON.parse(JSON.stringify(next)) as SchematicDocument]) {
      const { nets, signals, diagnostics, openNets } = decodeEditorGraph(current);
      expect(diagnostics).toEqual([]);
      expect(openNets).toEqual([]);
      expect(signals).toMatchObject([{ from: { ownerId: 'Ammeter_1', portId: 'out' }, to: { ownerId: 'S', portId: 'in2' } }]);
      const { scene } = circuitContext(current);
      const meter = getDocumentObstacleRects(current, new Set(['V', 'R', 'R2', 'S']));
      expect(meter).toHaveLength(1);
      expect(scene.conductors.every(c => routeClear(c.path, meter))).toBe(true);
      for (const [name, pins] of [
        ['bus', ['V.p', 'R2.p', reverse ? 'Ammeter_1.n' : 'Ammeter_1.p']],
        [loadNet, ['R.p', reverse ? 'Ammeter_1.p' : 'Ammeter_1.n']],
      ] as const) {
        const net = nets.find(n => n.nodeNames.includes(name))!;
        expect(net.terminals.map(t => t.ownerId + '.' + t.portId).sort()).toEqual([...pins].sort());
        const drawn = scene.conductors.find(c => c.netId === name)!.graph;
        const { terminals } = splitGraph(drawn);
        expect([...terminals.keys()].sort()).toEqual(pins.map(id => 'term:' + id).sort());
        expect(new Set(terminals.values()).size).toBe(1);
      }
    }
  });

  it('仅改变归属的二度点不截断断线路径，删除与接回都是一条真实支路', () => {
    const a = p(0, 0), b = p(120, 0);
    const route = buildRouteGraph('electrical:N', 'AB', [{ id: 'term:A.p', point: a }, { id: 'term:B.p', point: b }], [
      { id: '全长', path: [a, b], wireId: '全长' },
      { id: '中段', path: [p(20, 0), p(80, 0)], wireId: '中段' },
    ]);
    const graph = frozenWireGraph('N', route);
    const middle = graph.segments.find(s => s.wireIds?.length === 2)!;
    const doc = createEmptyDocument('circuit');
    const opened = editSegment(graph, middle.key).apply(doc);
    const frozen = opened.view!.openNets![0];
    expect(frozen.removed).toHaveLength(3);
    const split = splitGraph(frozen);
    expect(split.gaps).toHaveLength(1);
    expect([split.gaps[0].a, split.gaps[0].b]).toEqual(expect.arrayContaining([a, b]));
    expect(new Set(split.terminals.values()).size).toBe(2);
    expect(editSegment(frozen, middle.key, true).apply(opened).view!.openNets).toBeUndefined();
  });

  it('即使无点十字的两条线分别在交点细分，断线、重开后也不互通', () => {
    const mid = p(0, 0);
    const graph: WireGraph = {
      netId: 'N', removed: [],
      pins: ['A', 'B', 'C', 'D'].map((key, i) => ({ key, nodeId: key, point: [p(-10, 0), p(10, 0), p(0, -10), p(0, 10)][i] })),
      segments: [],
    };
    graph.segments = graph.pins.map(({ key, point }, i) => ({ key, from: key, to: i < 2 ? '横' : '竖', path: [point, mid] }));
    graph.segments.push({ key: '绕行', from: 'A', to: 'C', path: [p(-10, 0), p(-10, -10), p(0, -10)] });
    expect(validWireGraph(graph)).toBe(true);
    expect(new Set(splitGraph(graph).terminals.values()).size).toBe(1);
    const doc = editSegment(graph, '绕行').apply(createEmptyDocument('circuit'));
    const frozen = JSON.parse(JSON.stringify(doc.view!.openNets![0]));
    const { terminals, gaps } = splitGraph(frozen);
    expect(terminals.get('A')).toBe(terminals.get('B'));
    expect(terminals.get('C')).toBe(terminals.get('D'));
    expect(terminals.get('A')).not.toBe(terminals.get('C'));
    expect(gaps).toHaveLength(1);
    const four = { ...frozen, segments: graph.segments.map(s => ({ ...s, to: s.to === '竖' ? '横' : s.to })) };
    expect(new Set(splitGraph(four).terminals.values()).size).toBe(1);
  });

  it('断开重合覆盖的唯一导体时暂停所有来源，保留真实并行路径并拒绝在旁路上串表', () => {
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: ['A', 'B'].map(id => ({ id, type: 'R', value: 10, p: 'N', n: '0' })),
      connections: ['甲', '乙'].map(id => ({ id, from: { instanceId: 'A', portId: 'p' }, to: { instanceId: 'B', portId: 'p' } })),
    });
    const a = p(0, 0), b = p(100, 0);
    const route = buildRouteGraph('electrical:N', 'AB', [{ id: 'term:A.p', point: a }, { id: 'term:B.p', point: b }], [
      { id: '甲', path: [a, b], wireId: '甲' }, { id: '乙', path: [b, a], wireId: '乙' },
    ]);
    const graph = frozenWireGraph('N', route), key = graph.segments[0].key;
    expect(graph.segments).toHaveLength(1);
    const opened = editCanvasSegment(graph, key).apply(doc);
    const decoded = decodeEditorGraph(opened);
    expect(decoded.edges).toEqual([]);
    expect(decoded.nets.some(n => n.terminals.some(t => t.ownerId === 'A' && t.portId === 'p') &&
      n.terminals.some(t => t.ownerId === 'B' && t.portId === 'p'))).toBe(false);
    const pickup = { graph, keys: [key], tap: p(50, 0), scope: sink('示波器') };
    expect(measurementChoices(doc, pickup).branches).toHaveLength(1);
    graph.segments.push({ ...graph.segments[0], key: '实际旁路', wireIds: undefined, wireId: undefined, path: [a, p(0, 40), p(100, 40), b] });
    expect(measurementChoices(doc, pickup).branches).toEqual([]);
    expect(new Set(splitGraph({ ...graph, removed: [key] }).terminals.values()).size).toBe(1);
  });
});
