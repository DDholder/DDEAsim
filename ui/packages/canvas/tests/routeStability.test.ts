import { describe, expect, it } from 'vitest';
import { buildCircuitScene, derivedWireKey } from '../src/circuitScene.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { resolveAllWorldPorts } from '../src/geometry.js';
import { CommandHistory, createMoveNodeCommand } from '../src/history.js';
import { computeModelDigest, ensureDocumentView } from '../src/model.js';
import { planRouteDrag, planRouteReset } from '../src/routeEdit.js';
import { normalizeRouteGraph, validTopology } from '../src/routeTopology.js';
import type { SchematicDocument } from '../src/types.js';
import { wiredFixture } from './wiredFixture.js';
import { inspectConductors } from './routeTopologyOracle.js';

function context(document: SchematicDocument) {
  const ports = resolveAllWorldPorts(document);
  return { document, ports, paths: new Map(), scene: buildCircuitScene(document, validateCircuitDomain(document), ports, new Map()) };
}

// 每组覆盖五种操作，种子控制其顺序和目标坐标。重新打开后继续下一组。
function sequence(seed: number) {
  let state = seed;
  const next = (limit: number) => {
    state = (Math.imul(1664525, state) + 1013904223) >>> 0;
    return Math.floor(state / 4294967296 * limit);
  };
  return Array.from({ length: 10 }, () => {
    const kinds = ['元件', '母线', '支路', '重置', '取消'];
    return Array.from({ length: 5 }, () => ({ kind: kinds.splice(next(kinds.length), 1)[0], choice: next(12) }));
  }).flat();
}

function plan(scene: ReturnType<typeof context>, kind: string, choice: number) {
  const graph = scene.scene.routeGraphs.get('electrical:out')!;
  const previous = scene.document.view!.components.C1;
  if (kind === '元件') {
    const x = 500 + choice * 8;
    return createMoveNodeCommand('component', 'C1', previous, { ...previous, x: previous.x === x ? x + 4 : x });
  }
  const capacitor = graph.nodes.find(n => n.pins.includes('term:C1.p'))!.id;
  const load = graph.nodes.find(n => n.pins.includes('term:load.p'))!.id;
  const branch = graph.edges.find(e => e.from === capacitor || e.to === capacitor)!;
  if (kind === '重置') {
    return planRouteReset(scene, branch.id, derivedWireKey('out', branch.path[0], branch.path.at(-1)!));
  }
  const vertical = kind === '支路';
  const bus = graph.edges.find(e => e.from === load || e.to === load)!;
  const segments = [vertical ? branch : bus].flatMap(edge => edge.path.slice(1).map((b, index) => {
    const a = edge.path[index];
    return { edge, index, a, b, length: Math.abs(a.x - b.x) + Math.abs(a.y - b.y) };
  })).filter(s => (s.a.x === s.b.x) === vertical).sort((a, b) => b.length - a.length);
  const { edge, index, a, b } = segments[0];
  const grab = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
  const target = vertical ? { ...grab, x: 504 + choice * 8 } : { ...grab, y: 72 + choice * 4 };
  if (vertical && target.x === grab.x) target.x += 4;
  if (!vertical && target.y === grab.y) target.y += 2;
  const edit = planRouteDrag(scene, edge.id, edge.path, { kind: 'segment', index, target, grab }, { disableGridSnap: true });
  return edit?.command;
}

describe('局部走线连续操作', () => {
  it.each(Array.from({ length: 20 }, (_, i) => i + 1))('种子 %i 的 50 次混合操作保持几何与历史一致', seed => {
    const history = new CommandHistory(wiredFixture());
    const digest = computeModelDigest(history.getDocument());
    const original = context(history.getDocument());
    const far = (ctx: ReturnType<typeof context>) => JSON.stringify(['electrical:in', 'electrical:sw']
      .map(key => ctx.scene.routeGraphs.get(key)));
    const unchanged = far(original);
    let committed = 0, cancelled = 0;
    for (const [step, { kind, choice }] of sequence(seed).entries()) {
      const label = `第 ${step + 1} 步，${kind}，目标 ${choice}`;
      const before = history.getDocument();
      const encoded = JSON.stringify(before);
      const undoCount = history.getState().undoStack.length;
      const ctx = context(before);
      const command = plan(ctx, kind, choice);
      expect(command, label).toBeDefined();
      const preview = command!.apply(before);
      for (const graph of Object.values(preview.view!.routeGraphs ?? {})) {
        expect(inspectConductors(graph), label).toEqual([]);
      }
      expect(JSON.stringify(before), label).toBe(encoded);
      expect(history.getState().undoStack.length, label).toBe(undoCount);
      if (kind === '取消') {
        // 丢弃临时结果。下一次提交不应受到本次预览污染。
        expect(history.getDocument(), label).toBe(before);
        cancelled++;
      } else {
        const reopened = ensureDocumentView(JSON.parse(encoded));
        const replay = plan(context(reopened), kind, choice);
        expect(replay, label).toBeDefined();
        expect(JSON.stringify(replay!.apply(reopened)), label).toBe(JSON.stringify(preview));
        history.pushCommand(command!);
        const saved = JSON.stringify(history.getDocument());
        expect(saved, label).toBe(JSON.stringify(preview));
        expect(history.getState().undoStack.length, label).toBe(undoCount + 1);
        expect(history.getModelRevision(), label).toBe(0);
        expect(computeModelDigest(history.getDocument()), label).toEqual(digest);
        const after = context(ensureDocumentView(JSON.parse(saved)));
        expect(far(after), label).toBe(unchanged);
        for (const [key, graph] of after.scene.routeGraphs) {
          expect(validTopology(graph), label + key).toBe(true);
          expect(inspectConductors(graph), label + key).toEqual([]);
          expect(normalizeRouteGraph(graph), label + key).toEqual(graph);
          const stored = after.document.view!.routeGraphs?.[key];
          if (stored) expect(graph, label + key).toEqual(stored);
        }
        history.undo();
        expect(JSON.stringify(history.getDocument()), label).toBe(encoded);
        history.redo();
        expect(JSON.stringify(history.getDocument()), label).toBe(saved);
        committed++;
      }
      if ((step + 1) % 5 === 0) history.reset(ensureDocumentView(JSON.parse(JSON.stringify(history.getDocument()))));
    }
    expect({ committed, cancelled }).toEqual({ committed: 40, cancelled: 10 });
  });
});
