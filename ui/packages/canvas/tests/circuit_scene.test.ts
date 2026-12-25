import { wiredFixture as fixture } from './wiredFixture.js';
import { describe, expect, it } from 'vitest';
import {
  computeModelDigest, ensureDocumentView, findWorldPortForEndpoint, getDocumentObstacleRects,
  hitTestDocument, isOrthogonalPath, legacyControllerInterface, resolveAllWorldPorts, routeOrthogonalWire, screenToWorld, updateNodePlacement,
  validateCircuitDomain, worldToScreen, type Point, type SchematicDocument,
} from '../src/index.js';
import { buildCircuitScene, derivedWireKey, fitDiagram } from '../src/circuitScene.js';
import { buildScopeWiring } from '../src/scopeWiring.js';
import { editSegment } from '../src/wireSegments.js';
import { engineeringLabel } from '../src/electricalSymbols.js';

function scene(doc: SchematicDocument, paths = new Map<string, Point[]>()) {
  return buildCircuitScene(doc, validateCircuitDomain(doc), resolveAllWorldPorts(doc), paths);
}

describe('电路图显式接线与电网布局', () => {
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
