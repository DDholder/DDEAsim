import { describe, expect, it } from 'vitest';
import {
  computeModelDigest, createMoveNodeCommand, createSetViewportCommand, createSetWireLayoutCommand,
  createUpdateComponentPropsCommand, stripView, type RouteGraph, type SchematicDocument,
} from '@ddea/canvas';
import source from '../../../../examples/Buck闭环负载阶跃/buck_coupled.ddec?raw';
import { restoreEditorDraft, serializeEditorDraft } from '../src/editorDraft.js';
import { instrumentCommand, instrumentDiagram, withMeasurementPlan } from '../src/measurements.js';
import {
  applyCanvasCommand, applyDockLayoutChange, applyDraftRestore, applyProjectSaved, applyTrustStatus,
  createInitialWorkbenchState, isLayoutDirty, isModelDirty, isWorkbenchDirty, navigateProject, redoWorkbench, undoWorkbench,
} from '../src/workbenchState.js';

function open(doc: SchematicDocument = JSON.parse(source)) {
  return createInitialWorkbenchState('circuit', doc);
}

function layout(version: 1 | 2): RouteGraph {
  const a = { x: 0, y: 517.04 }, b = { x: 20, y: 517.04 };
  return {
    version, key: 'signal:source.out', signature: 'ab',
    pins: [{ id: 'source', point: a }, { id: 'target', point: b }],
    nodes: [{ id: 'a', pins: ['source'], point: a }, { id: 'b', pins: ['target'], point: b }],
    edges: [{ id: 'ab', from: 'a', to: 'b', path: [a, b], wireId: 'ab',
      ...(version === 2 && { wireIds: ['ab'], manual: true, manualAxes: [{ axis: 'y' as const, value: a.y }],
        owners: [{ id: 'ab', wireId: 'ab', reverse: false, order: 0 }] }) }],
    taps: {},
  };
}

describe('P01、P02　布线编辑与保存', () => {
  it('保留 Buck 原网格和小数反馈折点，远端移动与两次重开都不改变反馈接线', () => {
    const loaded = open(), original = loaded.history.present;
    const feedback = original.view!.wires.feedback;
    expect(feedback.waypoints.map(p => p.y)).toEqual([110, 110, 517.04, 517.04]);
    expect(original.view).toMatchObject({ snapToGrid: true, gridSize: 20 });
    const before = original.view!.components.Vin;
    const move = createMoveNodeCommand('component', 'Vin', before, { ...before, x: before.x - 40 });
    const moved = applyCanvasCommand(loaded, instrumentCommand(original, move));
    expect(moved.history.present.view!.components.Vin.x).toBe(before.x - 40);
    expect(moved.history.present.view!.routeGraphs?.['electrical:in']?.version).toBe(2);
    expect(isLayoutDirty(moved)).toBe(true);
    expect(isModelDirty(moved)).toBe(false);
    let doc = moved.history.present;
    for (let i = 0; i < 2; i++) {
      const saved = withMeasurementPlan(doc);
      expect(stripView(saved)).toEqual(stripView(original));
      doc = open(JSON.parse(JSON.stringify(saved))).history.present;
      expect(doc.view!.wires.feedback).toEqual(feedback);
      expect(doc.view!.routeGraphs).toEqual(moved.history.present.view!.routeGraphs);
      expect(instrumentDiagram(doc).connections?.find(c => c.id === 'feedback')).toMatchObject({
        from: { instanceId: 'Uout', portId: 'out' }, to: { instanceId: 'Error', portId: 'in2' },
      });
      expect(computeModelDigest(doc)).toBe(loaded.savedDigest);
    }
    expect(restoreEditorDraft(serializeEditorDraft(doc, loaded.savedDigest), original, loaded.savedDigest).view).toEqual(doc.view);
  });

  it('关联工程返回时保留磁盘上新调整的布局，即使模型摘要没有变化', () => {
    const payload = {
      sourcePath: 'buck.ddec', document: open().history.present, tree: null, probeTree: null, normalizedPlan: null,
      trustGranted: false, readOnly: false, knownDigests: {}, diagnostics: [],
    };
    const parent = navigateProject(open(), payload, 'open');
    const child = navigateProject(parent, { ...payload, sourcePath: 'sub.ddec' }, 'child');
    const external = structuredClone(payload);
    external.document.view!.wires.feedback.waypoints[1].x = 900;
    external.document.view!.wires.feedback.waypoints[2].x = 900;
    const back = navigateProject(child, external, 'back');
    expect(back.savedDigest).toBe(parent.savedDigest);
    expect(back.history.present.view!.wires.feedback).toEqual(external.document.view!.wires.feedback);
    expect(isWorkbenchDirty(back)).toBe(false);
  });

  it('平移、缩放与面板无提示，手调和撤销按保存位置提示，不改变模型修订或信任', () => {
    let state = open();
    state = applyTrustStatus(state, { trustGranted: true, pinnedDigest: state.savedDigest, readOnlyReason: null });
    const initial = state.history.present.view!;
    state = applyCanvasCommand(state, createSetViewportCommand(initial.viewport, { panX: 17, panY: 80, zoom: 1.3 }));
    state = applyDockLayoutChange(state, { leftOpen: false });
    expect(isWorkbenchDirty(state)).toBe(false);
    const adjusted = applyCanvasCommand(state, createSetWireLayoutCommand('feedback', initial.wires.feedback,
      { waypoints: initial.wires.feedback.waypoints.map(p => ({ ...p, x: p.x === 890 ? 920 : p.x })) }));
    expect(isWorkbenchDirty(adjusted)).toBe(true);
    expect(isWorkbenchDirty(undoWorkbench(adjusted))).toBe(false);
    expect(isLayoutDirty(redoWorkbench(undoWorkbench(adjusted)))).toBe(true);
    expect(adjusted.history.modelRevision).toBe(state.history.modelRevision);
    expect(adjusted.trust).toBe(state.trust);
    expect(computeModelDigest(adjusted.history.present)).toBe(state.savedDigest);
    const reply = { sourcePath: 'buck.ddec', digest: adjusted.savedDigest, viewOnly: true, savedRevision: 1 };
    const saved = applyProjectSaved(adjusted, reply);
    expect(isWorkbenchDirty(saved)).toBe(false);
    expect(isLayoutDirty(undoWorkbench(saved))).toBe(true);
    expect(isLayoutDirty(redoWorkbench(undoWorkbench(saved)))).toBe(false);
    const edited = applyCanvasCommand(adjusted, createUpdateComponentPropsCommand('Vin', { value: 25 }));
    const viewSaved = applyProjectSaved(edited, reply);
    expect(isLayoutDirty(viewSaved)).toBe(false);
    expect(isModelDirty(viewSaved)).toBe(true);
    const late = applyProjectSaved(edited, { ...reply, viewOnly: false }, state.history);
    expect(isModelDirty(late)).toBe(true);
    expect(isLayoutDirty(late)).toBe(true);
    expect(isWorkbenchDirty(applyProjectSaved(edited, { ...reply, viewOnly: false }))).toBe(false);
  });

  it.each([1, 2] as const)('第 %i 版布局和草稿往返保留路由身份，损坏引用拒绝恢复', version => {
    const state = open(), doc = state.history.present, graph = layout(version);
    const edited = applyCanvasCommand(state, { label: '联动调整连线', category: 'view', revert: () => doc,
      apply: current => ({ ...current, view: { ...current.view!, routeGraphs: { [graph.key]: graph } } }) });
    expect(isLayoutDirty(edited)).toBe(true);
    const text = serializeEditorDraft(edited.history.present, state.savedDigest);
    const restored = applyDraftRestore(state, restoreEditorDraft(text, doc, state.savedDigest));
    expect(restored.history.present.view?.routeGraphs?.[graph.key]).toEqual(graph);
    expect(restored.trust.trustGranted).toBe(false);
    expect(isLayoutDirty(restored)).toBe(true);
    expect(isLayoutDirty(undoWorkbench(restored))).toBe(false);
    const bad = JSON.parse(text);
    const edge = bad.document.view.routeGraphs[graph.key].edges[0];
    if (version === 2) edge.owners[0].order = 9;
    else edge.to = 'missing';
    expect(() => restoreEditorDraft(JSON.stringify(bad), doc, state.savedDigest)).toThrow('路由布局');
  });
});
