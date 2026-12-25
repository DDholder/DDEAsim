import { describe, expect, it } from 'vitest';
import { buildCircuitScene } from '../src/circuitScene.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { decodeEditorGraph } from '../src/editorGraph.js';
import { resolveAllWorldPorts } from '../src/geometry.js';
import { CommandHistory, createMoveNodeCommand, createRemoveSelectionCommand } from '../src/history.js';
import { computeModelDigest, createEmptyDocument, ensureDocumentView } from '../src/model.js';

describe('多分支编辑序列', () => {
  it('反复移动、重画、批量删除与撤销后，图和模型恢复一致', () => {
    const doc = ensureDocumentView({
      ...createEmptyDocument('circuit'),
      components: Array.from({ length: 32 }, (_, i) => ({
        id: 'R' + i, type: 'R', value: 10 + i, p: 'out', n: '0',
      })),
    });
    for (let i = 0; i < 32; i++) doc.view!.components['R' + i] = { x: 90 + i * 120, y: 200, rotation: 90 };
    const history = new CommandHistory(doc);
    const digest = computeModelDigest(doc);
    const times: number[] = [];
    const selected = doc.components!.slice(16).map(c => c.id);
    for (let i = 0; i < 45; i++) {
      const start = performance.now();
      const prev = history.getDocument().view!.components.R1;
      history.pushCommand(createMoveNodeCommand('component', 'R1', prev, { ...prev, x: prev.x + 10 }));
      const moved = history.getDocument();
      const scene = buildCircuitScene(moved, validateCircuitDomain(moved), resolveAllWorldPorts(moved), new Map());
      if (i >= 5) times.push(performance.now() - start);
      expect(scene.networks).toHaveLength(2);
      expect(computeModelDigest(moved)).toBe(digest);
      history.pushCommand(createRemoveSelectionCommand(selected, []));
      expect(decodeEditorGraph(history.getDocument()).nets.map(n => n.terminals.length)).toEqual([16, 16]);
      history.undo();
      expect(history.getDocument()).toBe(moved);
      history.undo();
      expect(history.getState().undoStack).toHaveLength(0);
    }
    expect(history.getDocument()).toEqual(doc);
    const p95 = times.sort((a, b) => a - b)[Math.ceil(times.length * 0.95) - 1];
    console.info(`32 条支路，移动命令至场景生成的 P95 为 ${p95.toFixed(2)} ms（不含浏览器绘制）`);
  });
});
