import { explicitController, wiredFixture as fixture } from './wiredFixture.js';
import { describe, expect, it } from 'vitest';
import {
  computeModelDigest, createMoveNodeCommand, createRemoveComponentCommand, ensureDocumentView, findWorldPortForEndpoint, getDocumentObstacleRects,
  hitTestDocument, isOrthogonalPath, legacyControllerInterface, resolveAllWorldPorts, routeOrthogonalWire, screenToWorld, updateNodePlacement,
  validateCircuitDomain, worldToScreen, type Point, type SchematicDocument,
} from '../src/index.js';
import { buildCircuitScene, derivedWireKey, fitDiagram } from '../src/circuitScene.js';
import { createMoveNodesCommand } from '../src/history.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import { buildBasePaths } from '../src/wireMove.js';
import { routeClear } from '../src/routeGeometry.js';
import { editSegment, wireGraph } from '../src/wireSegments.js';
import { engineeringLabel } from '../src/electricalSymbols.js';

function scene(doc: SchematicDocument, paths = new Map<string, Point[]>()) {
  return buildCircuitScene(doc, validateCircuitDomain(doc), resolveAllWorldPorts(doc), paths);
}

describe('电路图显式接线与电网布局', () => {
  it('两个同向端子已经对齐时沿元件边界直接相连，不追加引出线', () => {
    const doc = fixture();
    doc.components = [{ id: 'A', type: 'R', p: 'a', n: '0', value: 1 },
      { id: 'B', type: 'R', p: 'b', n: '0', value: 2 }];
    doc.view!.components = { A: { x: 120, y: 100, rotation: 90 }, B: { x: 200, y: 100, rotation: 90 } };
    const ends = resolveAllWorldPorts(doc).filter(p => p.resolved.port.portId === 'n');
    expect(ends.map(p => p.side)).toEqual(['bottom', 'bottom']);
    const path = ends.map(p => p.position);
    expect(scene(doc).routeBases.get('0')?.branches).toEqual([path]);
    expect(routeClear(path, getDocumentObstacleRects(doc))).toBe(true);
  });

  it('首个地端被遮挡不影响其它接地支路，搬开遮挡后不沿用孤立点', () => {
    const doc = fixture(), view = doc.view!;
    doc.components!.push({ id: 'block', type: 'Constant', value: 1 });
    view.components.block = { x: 80, y: 215 };
    const original = computeModelDigest(doc);
    const isolated = () => {
      const graph = scene(doc).routeGraphs.get('electrical:0')!;
      return graph.nodes.filter(n => !graph.edges.some(e => e.from === n.id || e.to === n.id)).flatMap(n => n.pins);
    };
    expect(isolated()).toEqual(['term:Vin.n']);
    expect(scene(doc).blockedPins).toContain('Vin.n');
    view.routeGraphs = { 'electrical:0': scene(doc).routeGraphs.get('electrical:0')! };
    view.components.block = { x: 1100, y: 215 };
    expect(isolated()).toEqual([]);
    expect(scene(doc).blockedPins).not.toContain('Vin.n');
    expect(computeModelDigest(doc)).toBe(original);
  });

  it('自动信号线可沿接收器边缘进入且避开本体，手调通道按端点身份优先复用', () => {
    const doc = explicitController(), ports = resolveAllWorldPorts(doc);
    const path = buildBasePaths(doc, ports).get('input')!;
    expect(routeClear(path, getDocumentObstacleRects(doc))).toBe(true);
    expect(path).toHaveLength(3);
    const start = path[0], end = path.at(-1)!;
    const manual = [start, { x: start.x, y: 472 }, { x: end.x, y: 472 }, end];
    doc.view!.wires.input = { waypoints: manual };
    expect(buildBasePaths(doc, ports).get('input')).toEqual(manual);
    doc.view!.wires.input.waypoints = [{ ...start, x: start.x + 1 }, ...manual.slice(1)];
    expect(buildBasePaths(doc, ports).get('input')).toEqual(path);
  });

  it('单移支路时自由抽头沿母线滑动，连同整个输出网一起移动时抽头和折线整体平移', () => {
    const doc = fixture();
    doc.components!.push({ id: 'R2', type: 'R', p: '0', n: 'out', value: 12 });
    doc.view!.components.R2 = { x: 600, y: 0, rotation: 90 };
    const to = { instanceId: 'R2', portId: 'n' };
    doc.connections!.push({ id: 'spur', from: { instanceId: 'L1', portId: 'n' }, to });
    const tap = { x: 580, y: 100 };
    const end = findWorldPortForEndpoint(resolveAllWorldPorts(doc), to)!.position;
    const path = [tap, { x: 580, y: 70 }, { x: end.x, y: 70 }, end];
    doc.view!.wires.spur = { tap, waypoints: path };
    const offset = (p: Point) => ({ ...p, x: p.x + 40, y: p.y - 20 });
    const move = (ids: string[]) => createMoveNodesCommand(ids.map(id => ({
      kind: 'component', id, placement: doc.view!.components[id], next: offset(doc.view!.components[id]),
    }))).apply(doc);
    const part = move(['R2']);
    expect(scene(part).electricalTaps.get('spur')).toEqual({ x: 620, y: 100 });
    expect(scene(part).projectedPaths.get('spur')).toEqual([{ x: 620, y: 100 }, { x: 620, y: 70 }, { x: end.x + 40, y: 70 }, offset(end)]);
    const all = move(['L1', 'C1', 'load', 'R2']);
    expect(scene(all).electricalTaps.get('spur')).toEqual(offset(tap));
    expect(scene(all).projectedPaths.get('spur')).toEqual(path.map(offset));
  });

  it('移动电容允许自由接点滑动，远处手调回流段、另一负载及模型保持不变', () => {
    const doc = fixture();
    const key = derivedWireKey('0', { x: 320, y: 260 }, { x: 520, y: 260 });
    const path = [{ x: 320, y: 260 }, { x: 320, y: 295 }, { x: 520, y: 295 }, { x: 520, y: 260 }];
    doc.view!.wires[key] = { waypoints: path };
    const previous = scene(doc);
    const move = createMoveNodeCommand('component', 'C1', doc.view!.components.C1, { x: 560, y: 200 });
    const moved = move.apply(doc);
    expect(computeModelDigest(moved)).toEqual(computeModelDigest(doc));
    const reopened = JSON.parse(JSON.stringify(moved));
    const drawing = scene(reopened);
    const points = drawing.networks.find(n => n.netId === '0')!.branches.flat();
    expect(points).toContainEqual(path[1]);
    expect(points).toContainEqual({ x: 560, y: path[2].y });
    for (const net of ['out', '0']) {
      const before = previous.routeGraphs.get(`electrical:${net}`)!, after = drawing.routeGraphs.get(`electrical:${net}`)!;
      const loadPin = findWorldPortForEndpoint(resolveAllWorldPorts(doc), { instanceId: 'load', portId: net === 'out' ? 'p' : 'n' })!.position;
      const load = before.edges.find(e => e.path.some(p => p.x === loadPin.x && p.y === loadPin.y))!;
      expect(after.edges.find(e => e.id === load.id)?.path.slice(-2)).toEqual(load.path.slice(-2));
      expect(after.ground).toEqual(before.ground);
      const pin = findWorldPortForEndpoint(resolveAllWorldPorts(reopened), { instanceId: 'C1', portId: net === 'out' ? 'p' : 'n' })!;
      const lead = after.edges.map(e => e.path).find(p => p[0].x === pin.position.x && p[0].y === pin.position.y)!;
      expect(lead.at(-1)).toEqual({ x: 560, y: net === 'out' ? 100 : 260 });
      expect(isOrthogonalPath(lead)).toBe(true);
    }
    expect(move.revert(moved)).toEqual(doc);
    const removed = createRemoveComponentCommand('load').apply(reopened);
    expect(scene(removed).routeBases.get('out')!.branches.flat().some(p => p.x === 660)).toBe(false);
  });

  it('手动引线用稳定身份追踪，移动时清理无约束回折，反复移动不增加折点', () => {
    let doc = fixture();
    const tap = { x: 520, y: 100 };
    const key = derivedWireKey('out', { x: 520, y: 146 }, tap);
    doc.view!.wires[key] = { waypoints: [{ x: 520, y: 146 }, { x: 520, y: 134 },
      { x: 490, y: 134 }, { x: 490, y: 112 }, { x: 520, y: 112 }, tap] };
    for (const x of [540, 560, 540]) {
      doc = createMoveNodeCommand('component', 'C1', doc.view!.components.C1, { x, y: 180 }).apply(doc);
      expect(doc.view!.wires[key]).toBeUndefined();
      const lead = scene(doc).conductors.find(s => s.path[0].x === x && s.path[0].y === 146)!;
      expect(lead.path).toEqual([{ x, y: 146 }, { x, y: 100 }]);
    }
  });

  it('删除并联负载后电压表负端仍有地线，正端、控制器反馈和门极驱动仍然接通', () => {
    const doc = explicitController();
    doc.connections!.find(w => w.id === 'minus')!.from.instanceId = 'load';
    const after = createRemoveComponentCommand('load').apply(doc);
    const ports = resolveAllWorldPorts(after);
    const drawing = scene(after);
    for (const [id, portId, net] of [['plus', 'p', 'out'], ['minus', 'n', '0']]) {
      const pin = findWorldPortForEndpoint(ports, { instanceId: 'VM', portId })!;
      expect(drawing.conductors.filter(c => c.id === id && c.netId === net).flatMap(c => c.path)).toContainEqual(pin.position);
    }
    expect([drawing.sampleCount, drawing.driveCount, drawing.refCount]).toEqual([1, 1, 1]);
  });

  it('删除负载不跨过已有断口找表笔落点，断口表不再指向被删端子', () => {
    const doc = explicitController();
    const pins = ['term:L1.n', 'term:C1.p', 'term:load.p'].map((key, i) => ({ key, point: { x: i * 100, y: 100 } }));
    const graph = wireGraph('out', pins, [{ path: pins.map(p => p.point) }], []);
    const cut = graph.segments[1].key;
    const opened = editSegment(graph, cut).apply(doc);
    const after = createRemoveComponentCommand('load').apply(opened);
    expect(after.connections?.some(w => w.id === 'plus')).toBe(false);
    expect(after.view?.openNets?.[0]).toMatchObject({ pins: pins.slice(0, 2), removed: [cut] });
    expect(opened.view?.openNets?.[0].pins).toHaveLength(3);
  });

  it('PWM 参考端可以沿同网改接，门极驱动不能转到别的开关', () => {
    const doc = explicitController();
    doc.connections!.find(w => w.id === 'ref')!.to = { instanceId: 'L1', portId: 'p' };
    const after = createRemoveComponentCommand('L1').apply(doc);
    const ref = after.connections!.find(w => w.id === 'ref')!.to;
    expect(after.components!.find(c => c.id === ref.instanceId)![ref.portId]).toBe('sw');
    const next = createRemoveComponentCommand('Q1').apply(after);
    expect(next.connections!.some(w => w.id === 'gate')).toBe(false);
    expect(next.connections!.find(w => w.id === 'ref')!.to).toEqual({ instanceId: 'D1', portId: 'n' });
  });

  it.each([false, true])('电压表两端均有观察线，保留原有母线和地线，接入线段 %s', tap => {
    const initial = ensureDocumentView(fixture());
    const base = scene(initial);
    const wires = ['p', 'n'].map(portId => ({
      id: portId, from: { instanceId: 'load', portId }, to: { instanceId: 'VM', portId },
    }));
    const doc = ensureDocumentView({ ...initial, components: [...initial.components!, { id: 'VM', type: 'MeasurementProbe' }],
      connections: [...initial.connections!, ...wires],
    });
    doc.view!.components.VM = { x: 940, y: 175 };
    const ports = resolveAllWorldPorts(doc);
    const paths = new Map(wires.map(w => {
      const first = findWorldPortForEndpoint(ports, w.from)!, last = findWorldPortForEndpoint(ports, w.to)!;
      if (tap) doc.view!.wires[w.id] = { waypoints: [], tap: { x: 605, y: w.id === 'p' ? 100 : 260 } };
      return [w.id, routeOrthogonalWire({ start: first.position, startSide: first.side, end: last.position, endSide: last.side })];
    }));
    const measured = scene(doc, paths);
    for (const wire of wires) {
      const id = wire.id === 'p' ? 'out' : '0';
      const after = measured.networks.find(n => n.netId === id)!;
      const before = base.networks.find(n => n.netId === id)!;
      expect(after.branches).toEqual(before.branches);
      expect(after.ground).toEqual(before.ground);
      const pin = findWorldPortForEndpoint(ports, wire.to)!;
      const branch = measured.conductors.filter(c => c.id === wire.id && c.netId === id);
      expect(branch.flatMap(c => c.path)).toContainEqual(pin.position);
      expect(branch.every(c => c.source.resolved.ownerId !== 'VM')).toBe(true);
      if (tap) expect(measured.projectedPaths.get(wire.id)?.[0]).toEqual(doc.view!.wires[wire.id].tap);
    }
  });

  it('只为真实端子绘制母线、结点和地，不推断采样和门极连线，不改变模型摘要', () => {
    const source = fixture();
    const digest = computeModelDigest(source);
    const doc = ensureDocumentView(source);
    const view = scene(doc);
    const net = (id: string) => view.networks.find(n => n.netId === id)!;
    expect(validateCircuitDomain(doc).diagnostics).toEqual([]);
    expect(view.networks).toHaveLength(4);
    expect(view.connected.size).toBe(12);
    expect(net('in').branches).toHaveLength(2);
    expect(net('sw').junctions).toEqual([{ x: 320, y: 100 }]);
    expect(net('out').junctions).toEqual([{ x: 520, y: 100 }]);
    expect(net('0').ground).toEqual({ x: 320, y: 260 });
    expect(net('0').junctions).toEqual([{ x: 320, y: 260 }, { x: 520, y: 260 }]);
    expect(view).toMatchObject({ driveCount: 0, refCount: 0, sampleCount: 0 });
    expect(view.projectedPaths.size).toBe(0);
    expect(resolveAllWorldPorts(doc).filter(p => p.resolved.ownerId === 'self')).toHaveLength(2);
    expect(doc.instances?.[0].ports).toBeUndefined();
    expect(doc.connections).toHaveLength(2);
    expect(computeModelDigest(doc)).toBe(digest);
    expect(computeModelDigest(source)).toBe(digest);
  });

  it('内置图自带接地元件时不再补画接地；调换元件顺序不影响布局和闭环方向', () => {
    const source = fixture();
    source.components!.push({ id: 'GND', type: 'Ground', gnd: '0' });
    source.components!.reverse();
    const doc = ensureDocumentView(source);
    const view = scene(doc);
    expect(view.networks.find(n => n.netId === '0')?.ground).toBeUndefined();
    expect(view.connected.size).toBe(13);
    const ports = resolveAllWorldPorts(doc);
    for (const c of doc.connections!) {
      const from = findWorldPortForEndpoint(ports, c.from)!;
      const to = findWorldPortForEndpoint(ports, c.to)!;
      expect(from.side).toBe('left');
      expect(to.side).toBe('right');
      expect(from.position.y).toBe(to.position.y);
      expect(from.position.x).toBeGreaterThan(to.position.x);
    }
    expect(findWorldPortForEndpoint(ports, { instanceId: 'D1', portId: 'n' })!.side).toBe('top');
    expect(findWorldPortForEndpoint(ports, { instanceId: 'load', portId: 'n' })!.side).toBe('bottom');
  });

  it('没有可靠采样证据、没有端子绑定或指定其它引脚时不猜测连线', () => {
    const doc = ensureDocumentView(fixture());
    doc.probes = [];
    doc.components!.find(c => c.id === 'Q1')!.drive = 'unknown';
    expect(scene(doc)).toMatchObject({ driveCount: 0, sampleCount: 0 });
    doc.instances![0].ports = [];
    expect(validateCircuitDomain(doc).errorConnectionIds).toHaveLength(2);
    const source = fixture();
    source.components!.find(c => c.id === 'L1')!.n = 'other';
    const broken = ensureDocumentView(source);
    expect(scene(broken).sampleCount).toBe(0);
    expect(validateCircuitDomain(broken).valid).toBe(false);
  });

  it('显式连线覆盖物理路径和驱动，保留尚未连通的同名支路', () => {
    const doc = ensureDocumentView(fixture());
    doc.connections!.push(
      { id: 'i', from: { instanceId: 'Vin', portId: 'p' }, to: { instanceId: 'Q1', portId: 'p' } },
      { id: 's', from: { instanceId: 'Q1', portId: 'n' }, to: { instanceId: 'L1', portId: 'p' } },
      { id: 'd', from: { instanceId: 'self', portId: 'duty' }, to: { instanceId: 'Q1', portId: 'drive' } },
    );
    const view = scene(doc, new Map([
      ['i', [{ x: 80, y: 145 }, { x: 80, y: 100 }, { x: 152, y: 100 }]],
      ['s', [{ x: 248, y: 100 }, { x: 376, y: 100 }]],
    ]));
    expect(view.networks.find(n => n.netId === 'in')!.branches).toHaveLength(0);
    expect(view.networks.find(n => n.netId === 'sw')!.branches).toHaveLength(1);
    expect(view.driveCount).toBe(0);
    expect(validateCircuitDomain(doc).errorConnectionIds).toContain('d');
  });

  it('编辑器移动及自定义旋转后仍能命中，视口不裁剪导入图', () => {
    const original = ensureDocumentView(fixture());
    const moved = ensureDocumentView(updateNodePlacement(original, 'component', 'L1', { x: 440, y: 60, rotation: 180 }));
    expect(moved.view!.components.L1).toEqual({ x: 440, y: 60, rotation: 180 });
    const point = { x: 484, y: 60 };
    const branch = scene(moved).networks.find(n => n.netId === 'sw')!.branches;
    expect(branch.every(path => isOrthogonalPath(path))).toBe(true);
    expect(branch.flat()).toContainEqual(point);
    const viewport = fitDiagram(getDocumentObstacleRects(moved), 620, 360);
    for (const p of resolveAllWorldPorts(moved)) {
      const screen = worldToScreen(p.position, viewport);
      expect(screen.x).toBeGreaterThan(0);
      expect(screen.x).toBeLessThan(620);
      expect(screen.y).toBeGreaterThan(0);
      expect(screen.y).toBeLessThan(360);
      const hit = hitTestDocument(moved, screenToWorld(screen, viewport), new Map());
      expect(hit.kind).toBe('port');
    }
  });

  it('根端口、实例及其输入输出可独立重命名，缓存不能掩盖错误的端口契约', () => {
    const doc = fixture();
    const binding = { id: 'reg', feedback: 'voltage', command: 'ratio', input: 'sensor', output: 'cmd' };
    const inst = doc.instances![0];
    inst.instanceId = binding.id;
    inst.targetProjectId = 'controller';
    doc.ports[0].portId = binding.command;
    doc.ports[1].portId = binding.feedback;
    doc.connections = [
      { from: { instanceId: 'self', portId: binding.feedback }, to: { instanceId: binding.id, portId: binding.input } },
      { from: { instanceId: binding.id, portId: binding.output }, to: { instanceId: 'self', portId: binding.command } },
    ];
    expect(legacyControllerInterface(doc)).toEqual(binding);
    doc.view!.controllerWiring = binding;
    doc.ports[0].unit = 'V';
    expect(legacyControllerInterface(doc)).toBeUndefined();
    doc.connections = [];
    expect(legacyControllerInterface(doc)).toBeUndefined();
    doc.ports = [{ ...doc.ports[0], portId: 'extra' }];
    expect(resolveAllWorldPorts(doc).filter(p => p.resolved.ownerId === binding.id)
      .map(p => p.resolved.port.portId)).toEqual(['sensor', 'cmd']);
    inst.fidelity = 'L0';
    expect(legacyControllerInterface(doc)).toBeUndefined();
  });

  it('只改变参数显示，反向驱动仍报错', () => {
    const doc = ensureDocumentView(fixture());
    expect(doc.components!.map(engineeringLabel)).toEqual(['24 V', '', '', '100 µH', '220 µF', '12 Ω']);
    const inst = doc.instances![0];
    inst.ports = resolveAllWorldPorts(doc).filter(p => p.resolved.ownerId === inst.instanceId).map(p => p.resolved.port);
    const c = doc.connections![0];
    [c.from, c.to] = [c.to, c.from];
    expect(legacyControllerInterface(doc)).toBeUndefined();
    expect(validateCircuitDomain(doc).diagnostics.map(d => d.code)).toContain('connection.direction');
  });

  it('派生电气段支持自定义折线，不改变模型摘要；T 型分支投影与断线重连后保留自定义路径', () => {
    const source = fixture();
    const digest = computeModelDigest(source);
    const doc = ensureDocumentView(source);
    const key = derivedWireKey('0', { x: 320, y: 260 }, { x: 520, y: 260 });
    const customPath: Point[] = [
      { x: 320, y: 260 },
      { x: 320, y: 295 },
      { x: 520, y: 295 },
      { x: 520, y: 260 },
    ];
    doc.view!.wires[key] = { waypoints: customPath };
    const view = scene(doc);
    const gnd = view.networks.find(n => n.netId === '0')!;
    expect(gnd.separateGroundLead).toBe(true);
    expect(view.conductors.find(c => c.layoutKey === key)?.path).toEqual(customPath);
    expect(computeModelDigest(doc)).toBe(digest);

    // 断线再接回后，自定义路径键保持稳定并继续生效
    const cutSeg = view.conductors.find(c => c.netId === '0' && c.layoutKey !== key)!;
    const opened = editSegment(cutSeg.graph, cutSeg.key).apply(doc);
    const openedView = scene(opened);
    expect(openedView.conductors.find(c => c.layoutKey === key)?.path).toEqual(customPath);
    const restored = editSegment(cutSeg.graph, cutSeg.key, true).apply(opened);
    expect(scene(restored).conductors.find(c => c.layoutKey === key)?.path).toEqual(customPath);

    // 新增 T 型分支应吸附到自定义后的导线上，并保留自身自定义路径，且修改视图路径不改变模型摘要
    doc.components!.push({ id: 'R2', type: 'R', p: '0', n: 'out', value: 12 });
    doc.view!.components.R2 = { x: 420, y: 360, rotation: 90 };
    doc.connections!.push({ id: 'spur_r2', from: { instanceId: 'D1', portId: 'p' }, to: { instanceId: 'R2', portId: 'p' } });
    const digestWithR2 = computeModelDigest(doc);
    doc.view!.wires.spur_r2 = { waypoints: [], tap: { x: 420, y: 295 } };
    const withSpur = scene(doc);
    expect(withSpur.electricalTaps.get('spur_r2')).toEqual({ x: 420, y: 295 });
    const ports = resolveAllWorldPorts(doc);
    const r2p = findWorldPortForEndpoint(ports, { instanceId: 'R2', portId: 'p' })!;
    const spurCustom: Point[] = [
      { x: 420, y: 295 },
      { x: 445, y: 295 },
      { x: 445, y: r2p.position.y },
      r2p.position,
    ];
    doc.view!.wires.spur_r2 = { waypoints: spurCustom, tap: { x: 420, y: 295 } };
    const wired = buildScopeWiring(doc, ports, new Map(), scene(doc));
    expect(wired.wirePaths.get('spur_r2')).toEqual(spurCustom);
    expect(computeModelDigest(doc)).toBe(digestWithR2);
  });
});
