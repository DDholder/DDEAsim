import {
  ensureDocumentView,
  getConnectionId,
  resolveNodePlacement,
  updateNodePlacement,
  updateWireLayout,
  updateWireWaypoints,
  withUpdatedView,
} from './model.js';
import { planNodeRemoval, rewireOpenNets } from './wireSegments.js';
import { moveWiring, type MoveWiring } from './wireMove.js';
import type {
  ComponentDecl,
  ConnectionDecl,
  InstanceDecl,
  NodePlacement,
  Point,
  ProbeDecl,
  SchematicDocument,
  ViewportState,
  WireViewLayout,
} from './types.js';

export type EditCategory = 'model' | 'view';

export interface CanvasCommand {
  readonly id?: string;
  readonly label: string;
  readonly category: EditCategory;
  /** Optional merge key for coalescing consecutive drags/pans without bloating history. */
  readonly mergeKey?: string;
  /** 需要可见端口的视图操作可在工作台展开仪器后预先计算布局。 */
  withDiagram?(diagram: SchematicDocument): CanvasCommand;
  apply(doc: SchematicDocument): SchematicDocument;
  revert(doc: SchematicDocument): SchematicDocument;
}

export interface HistoryEntry {
  readonly command: CanvasCommand;
  readonly beforeDoc: SchematicDocument;
  readonly afterDoc: SchematicDocument;
}

export interface HistoryState {
  readonly present: SchematicDocument;
  readonly undoStack: readonly HistoryEntry[];
  readonly redoStack: readonly HistoryEntry[];
  /** Increments ONLY on 'model' commands (apply, undo, or redo), never on 'view'-only edits. */
  readonly modelRevision: number;
  /** Increments on every apply/undo/redo regardless of category. */
  readonly viewRevision: number;
}

export interface HistoryStepResult {
  readonly state: HistoryState;
  readonly modelChanged: boolean;
  readonly command: CanvasCommand | null;
}

export function createHistory(initialDoc: SchematicDocument): HistoryState {
  return {
    present: ensureDocumentView(initialDoc),
    undoStack: [],
    redoStack: [],
    modelRevision: 0,
    viewRevision: 0,
  };
}

export function canUndo(state: HistoryState): boolean {
  return state.undoStack.length > 0;
}

export function canRedo(state: HistoryState): boolean {
  return state.redoStack.length > 0;
}

export function pushCommand(state: HistoryState, command: CanvasCommand): HistoryStepResult {
  const edited = command.apply(state.present);
  if (edited === state.present) return { state, modelChanged: false, command: null };
  const nextDoc = ensureDocumentView(edited);
  const modelChanged = command.category === 'model';

  const lastEntry =
    state.undoStack.length > 0 ? state.undoStack[state.undoStack.length - 1] : null;
  const shouldMerge =
    Boolean(command.mergeKey) &&
    lastEntry !== null &&
    lastEntry.command.mergeKey === command.mergeKey &&
    lastEntry.command.category === command.category;

  let nextUndoStack: HistoryEntry[];
  if (shouldMerge && lastEntry) {
    // 闭包只保留手势起点。捕获整个 lastEntry 会串起每一帧的中间文档。
    const beforeDoc = lastEntry.beforeDoc;
    const mergedCommand: CanvasCommand = {
      id: command.id ?? lastEntry.command.id,
      label: command.label,
      category: command.category,
      mergeKey: command.mergeKey,
      apply: () => nextDoc,
      revert: () => beforeDoc,
    };
    nextUndoStack = [
      ...state.undoStack.slice(0, -1),
      {
        command: mergedCommand,
        beforeDoc,
        afterDoc: nextDoc,
      },
    ];
  } else {
    nextUndoStack = [
      ...state.undoStack,
      {
        command,
        beforeDoc: state.present,
        afterDoc: nextDoc,
      },
    ];
  }

  return {
    state: {
      present: nextDoc,
      undoStack: nextUndoStack,
      redoStack: [],
      modelRevision: state.modelRevision + (modelChanged ? 1 : 0),
      viewRevision: state.viewRevision + 1,
    },
    modelChanged,
    command,
  };
}

export function undo(state: HistoryState): HistoryStepResult {
  if (state.undoStack.length === 0) {
    return { state, modelChanged: false, command: null };
  }
  const entry = state.undoStack[state.undoStack.length - 1];
  const modelChanged = entry.command.category === 'model';

  return {
    state: {
      present: entry.beforeDoc,
      undoStack: state.undoStack.slice(0, -1),
      redoStack: [...state.redoStack, entry],
      modelRevision: state.modelRevision + (modelChanged ? 1 : 0),
      viewRevision: state.viewRevision + 1,
    },
    modelChanged,
    command: entry.command,
  };
}

export function redo(state: HistoryState): HistoryStepResult {
  if (state.redoStack.length === 0) {
    return { state, modelChanged: false, command: null };
  }
  const entry = state.redoStack[state.redoStack.length - 1];
  const modelChanged = entry.command.category === 'model';

  return {
    state: {
      present: entry.afterDoc,
      undoStack: [...state.undoStack, entry],
      redoStack: state.redoStack.slice(0, -1),
      modelRevision: state.modelRevision + (modelChanged ? 1 : 0),
      viewRevision: state.viewRevision + 1,
    },
    modelChanged,
    command: entry.command,
  };
}

/** 将同一手势的子操作在候选文档上一起执行，全部成功才交给历史栈。 */
export function createBatchCommand(label: string, commands: readonly CanvasCommand[], mergeKey?: string): CanvasCommand {
  const steps = [...commands];
  let before: SchematicDocument | undefined;
  return {
    label, mergeKey,
    category: steps.some(step => step.category === 'model') ? 'model' : 'view',
    apply(doc) {
      const result = steps.reduce((candidate, step) => step.apply(candidate), doc);
      before = doc;
      return result;
    },
    revert: doc => before ?? doc,
  };
}

export class CommandHistory {
  private state: HistoryState;

  constructor(initialDoc: SchematicDocument) {
    this.state = createHistory(initialDoc);
  }

  public getState(): HistoryState {
    return this.state;
  }

  public getDocument(): SchematicDocument {
    return this.state.present;
  }

  public getModelRevision(): number {
    return this.state.modelRevision;
  }

  public getViewRevision(): number {
    return this.state.viewRevision;
  }

  public canUndo(): boolean {
    return canUndo(this.state);
  }

  public canRedo(): boolean {
    return canRedo(this.state);
  }

  public pushCommand(command: CanvasCommand): HistoryStepResult {
    const res = pushCommand(this.state, command);
    this.state = res.state;
    return res;
  }

  public undo(): HistoryStepResult {
    const res = undo(this.state);
    this.state = res.state;
    return res;
  }

  public redo(): HistoryStepResult {
    const res = redo(this.state);
    this.state = res.state;
    return res;
  }

  public reset(doc: SchematicDocument): void {
    this.state = createHistory(doc);
  }
}

// ---------- Built-in View-only Commands ----------

export function createMoveNodeCommand(
  ownerKind: 'component' | 'instance' | 'port',
  id: string,
  prevPlacement: NodePlacement,
  nextPlacement: NodePlacement,
  mergeKey?: string,
): CanvasCommand {
  return createMoveNodesCommand([{ kind: ownerKind, id, placement: prevPlacement, next: nextPlacement }], undefined, mergeKey);
}

export function createMoveNodesCommand(
  moves: readonly { kind: 'component' | 'instance' | 'port'; id: string; placement: NodePlacement; next: NodePlacement }[],
  wiring?: MoveWiring,
  mergeKey?: string,
): CanvasCommand {
  const { kind, id } = moves[0];
  const place = (doc: SchematicDocument, revert = false) => withUpdatedView(doc, view => {
    for (const m of moves) {
      const group = m.kind === 'component' ? view.components : m.kind === 'instance' ? view.instances : view.ports;
      group[m.id] = { ...(revert ? m.placement : m.next) };
    }
    return view;
  });
  // 预览和提交共用同一组折点，历史记录只需保留布局，无需保留整张渲染场景。
  const plan = (doc: SchematicDocument, context?: MoveWiring) => {
    const result = moveWiring(doc, place(doc), context);
    return { wires: result.view!.wires, netRoutes: result.view!.netRoutes, routeGraphs: result.view!.routeGraphs,
      placements: result.view, rejected: result === doc };
  };
  const layout = wiring && plan(wiring.document, wiring);
  let before: SchematicDocument | undefined;
  const command = (prepared?: typeof layout): CanvasCommand => ({
    label: moves.length > 1 ? '移动所选对象' : `移动${kind === 'component' ? '器件' : kind === 'instance' ? '实例' : '端口'} ${id}`,
    category: 'view',
    mergeKey,
    apply(doc) {
      before = doc;
      if (prepared?.rejected) return doc;
      const next = place(doc);
      if (!prepared) return moveWiring(doc, next);
      next.view!.wires = prepared.wires;
      if (prepared.netRoutes) next.view!.netRoutes = prepared.netRoutes;
      if (prepared.routeGraphs) next.view!.routeGraphs = prepared.routeGraphs;
      for (const m of moves) {
        const group = m.kind === 'component' ? next.view!.components : m.kind === 'instance' ? next.view!.instances : next.view!.ports;
        const source = m.kind === 'component' ? prepared.placements?.components : m.kind === 'instance' ? prepared.placements?.instances : prepared.placements?.ports;
        if (source?.[m.id]) group[m.id] = { ...source[m.id] };
      }
      return next;
    },
    revert: doc => before ?? place(doc, true),
    ...(!prepared && { withDiagram: (diagram: SchematicDocument) => command(plan(diagram)) }),
  });
  return command(layout);
}

export function createRotateNodeCommand(
  ownerKind: 'component' | 'instance' | 'port',
  id: string,
  deltaDeg = 90,
): CanvasCommand {
  let capturedPrev: NodePlacement | null = null;
  return {
    label: `旋转${ownerKind === 'component' ? '器件' : ownerKind === 'instance' ? '实例' : '端口'} ${id}`,
    category: 'view',
    apply: (doc) => {
      const prev = capturedPrev ?? resolveNodePlacement(doc, ownerKind, id);
      capturedPrev = { ...prev };
      const nextRot = (((prev.rotation ?? 0) + deltaDeg) % 360 + 360) % 360;
      return updateNodePlacement(doc, ownerKind, id, { ...prev, rotation: nextRot });
    },
    revert: (doc) => {
      if (!capturedPrev) return doc;
      return updateNodePlacement(doc, ownerKind, id, capturedPrev);
    },
  };
}

export function createSetViewportCommand(
  prevViewport: ViewportState,
  nextViewport: ViewportState,
  mergeKey = 'viewport',
): CanvasCommand {
  return {
    label: '更新视口',
    category: 'view',
    mergeKey,
    apply: (doc) =>
      withUpdatedView(doc, (view) => ({
        ...view,
        viewport: { ...nextViewport },
      })),
    revert: (doc) =>
      withUpdatedView(doc, (view) => ({
        ...view,
        viewport: { ...prevViewport },
      })),
  };
}

export function createSetWireWaypointsCommand(
  connectionId: string,
  prevWaypoints: readonly Point[],
  nextWaypoints: readonly Point[],
  mergeKey?: string,
): CanvasCommand {
  return {
    label: `调整连线路径 ${connectionId}`,
    category: 'view',
    mergeKey,
    apply: (doc) => updateWireWaypoints(doc, connectionId, nextWaypoints),
    revert: (doc) => updateWireWaypoints(doc, connectionId, prevWaypoints),
  };
}

export function createSetWireLayoutCommand(
  wireKey: string,
  prevLayout: WireViewLayout | undefined,
  nextLayout: WireViewLayout | undefined,
  mergeKey?: string,
  label?: string,
): CanvasCommand {
  const cloneLayout = (layout: WireViewLayout | undefined): WireViewLayout | undefined =>
    layout
      ? {
          waypoints: layout.waypoints.map((pt) => ({ x: pt.x, y: pt.y })),
          ...(layout.tap ? { tap: { x: layout.tap.x, y: layout.tap.y } } : {}),
        }
      : undefined;
  const before = cloneLayout(prevLayout);
  const after = cloneLayout(nextLayout);
  return {
    label: label ?? `调整连线路径 ${wireKey}`,
    category: 'view',
    mergeKey,
    apply: (doc) => updateWireLayout(doc, wireKey, after),
    revert: (doc) => updateWireLayout(doc, wireKey, before),
  };
}

// ---------- Built-in Model Commands ----------

export function createAddComponentCommand(
  component: ComponentDecl,
  placement?: NodePlacement,
): CanvasCommand {
  let prevViewEntry: NodePlacement | undefined;
  return {
    label: `添加器件 ${component.id}`,
    category: 'model',
    apply: (doc) => {
      prevViewEntry = doc.view?.components[component.id];
      const nextDoc: SchematicDocument = {
        ...doc,
        components: [...(doc.components ?? []), component],
      };
      return placement
        ? updateNodePlacement(nextDoc, 'component', component.id, placement)
        : nextDoc;
    },
    revert: (doc) => {
      const filtered = (doc.components ?? []).filter((c) => c.id !== component.id);
      return withUpdatedView(
        { ...doc, components: filtered },
        (view) => {
          const components = { ...view.components };
          if (prevViewEntry) {
            components[component.id] = prevViewEntry;
          } else {
            delete components[component.id];
          }
          return { ...view, components };
        },
      );
    },
  };
}

export function createRemoveComponentCommand(componentId: string): CanvasCommand {
  return createRemoveSelectionCommand([componentId], [], `移除器件 ${componentId}`);
}

/** 在原数组上统一解析选区，避免先删一条无 ID 边后其余边的下标漂移。 */
export function createRemoveSelectionCommand(
  nodes: readonly string[], connections: readonly string[], label = '删除所选对象',
): CanvasCommand {
  const selected = new Set(nodes);
  const lines = new Set(connections);
  let before: SchematicDocument | undefined;
  return {
    label, category: 'model',
    apply(doc) {
      before = doc;
      const ids = new Set(doc.components?.filter(c => selected.has(c.id)).map(c => c.id));
      const instances = new Set(doc.instances?.filter(i => selected.has(i.instanceId)).map(i => i.instanceId));
      for (const id of instances) ids.add(id);
      const kept: ConnectionDecl[] = [];
      const wires = { ...doc.view?.wires };
      const { moved, openNets } = planNodeRemoval(doc, ids, lines);
      for (const [index, original] of (doc.connections ?? []).entries()) {
        const key = getConnectionId(original, index);
        const wire = moved.get(original) ?? original;
        if (lines.has(key) || [wire.from, wire.to].some(p => ids.has(p.componentId ?? p.instanceId))) {
          delete wires[key];
          continue;
        }
        const nextKey = getConnectionId(wire, kept.length);
        if (key !== nextKey && wires[key]) {
          wires[nextKey] = wires[key];
          delete wires[key];
        }
        kept.push(wire);
      }
      if (!ids.size && kept.length === (doc.connections?.length ?? 0)) return doc;
      const next = { ...doc };
      if (doc.components) next.components = doc.components.filter(c => !ids.has(c.id));
      if (instances.size) {
        next.instances = doc.instances!.filter(i => !instances.has(i.instanceId));
        if (Array.isArray(doc.netBindings)) next.netBindings = doc.netBindings.filter(b => !instances.has(b.instanceId));
        if (doc.pathOverrides) next.pathOverrides = doc.pathOverrides.filter(p => !instances.has(p.path.split('/')[0]));
      }
      if (doc.connections) next.connections = kept;
      return withUpdatedView(next, view => {
        if (instances.size && view.instancePorts) {
          view.instancePorts = { ...view.instancePorts };
          for (const id of instances) delete view.instancePorts[id];
        }
        for (const id of ids) {
          if (instances.has(id)) delete view.instances[id];
          else delete view.components[id];
        }
        if (openNets?.length) view.openNets = openNets;
        else if (openNets) delete view.openNets;
        return { ...view, wires };
      });
    },
    revert: doc => before ?? doc,
  };
}

export function createUpdateComponentPropsCommand(
  componentId: string,
  patch: Record<string, unknown>,
): CanvasCommand {
  let prevComponent: ComponentDecl | null = null;
  return {
    label: `更新器件 ${componentId}`,
    category: 'model',
    apply: (doc) => {
      const comps = doc.components ?? [];
      const idx = comps.findIndex((c) => c.id === componentId);
      if (idx < 0) return doc;
      prevComponent = { ...comps[idx] };
      const nextComps = [...comps];
      nextComps[idx] = { ...comps[idx], ...patch };
      // 显式清空可选参数时，内存中的模型与保存后重新打开的模型保持一致。
      for (const key of Object.keys(patch)) {
        if (patch[key] === undefined) delete nextComps[idx][key];
      }
      return { ...doc, components: nextComps };
    },
    revert: (doc) => {
      if (!prevComponent) return doc;
      const nextComps = (doc.components ?? []).map((c) =>
        c.id === componentId ? prevComponent! : c,
      );
      return { ...doc, components: nextComps };
    },
  };
}

export function createAddConnectionCommand(
  connection: ConnectionDecl,
  waypoints?: readonly Point[],
  tap?: Point,
): CanvasCommand {
  let assignedId: string | undefined = connection.id;
  let beforeSplit: SchematicDocument | undefined;
  return {
    label: `连接 ${connection.from.instanceId}.${connection.from.portId} -> ${connection.to.instanceId}.${connection.to.portId}`,
    category: 'model',
    apply: (doc) => {
      const rewired = rewireOpenNets(doc, connection);
      beforeSplit = rewired === doc ? undefined : doc;
      doc = rewired;
      const conns = doc.connections ?? [];
      let n = conns.length + 1;
      const nextId = () => `wire_${n++}_${connection.from.instanceId}_${connection.from.portId}`;
      let connId = assignedId ?? nextId();
      // 删除一条分支后从相同端点再次接线，不能复用仍在使用的编号。
      while (!assignedId && (conns.some(c => c.id === connId) || doc.view?.wires[connId])) connId = nextId();
      assignedId = connId;
      const nextConn: ConnectionDecl = { ...connection, id: connId };
      const nextDoc: SchematicDocument = {
        ...doc,
        connections: [...conns, nextConn],
      };
      if (tap) return withUpdatedView(nextDoc, view => ({
        ...view, wires: { ...view.wires, [connId]: { waypoints: [], tap } },
      }));
      return waypoints && waypoints.length > 0
        ? updateWireWaypoints(nextDoc, connId, waypoints)
        : nextDoc;
    },
    revert: (doc) => {
      if (beforeSplit) return beforeSplit;
      const filtered = (doc.connections ?? []).filter((c) => c.id !== assignedId);
      return withUpdatedView(
        { ...doc, connections: filtered },
        (view) => {
          if (!assignedId) return view;
          const wires = { ...view.wires };
          delete wires[assignedId];
          return { ...view, wires };
        },
      );
    },
  };
}

export function createRemoveConnectionCommand(connectionIdOrIndex: string | number): CanvasCommand {
  let removed: { index: number; conn: ConnectionDecl } | null = null;
  let previousWires: Record<string, WireViewLayout> | undefined;

  return {
    label: `移除连线 ${String(connectionIdOrIndex)}`,
    category: 'model',
    apply: (doc) => {
      const conns = doc.connections ?? [];
      let idx =
        typeof connectionIdOrIndex === 'number'
          ? connectionIdOrIndex
          : conns.findIndex((c, i) => getConnectionId(c, i) === connectionIdOrIndex);
      if (idx < 0) idx = conns.findIndex((c, i) => !c.id && `conn_${i}` === connectionIdOrIndex);
      if (idx < 0 || idx >= conns.length) return doc;
      const target = conns[idx];
      removed = { index: idx, conn: target };
      previousWires = doc.view?.wires;
      return withUpdatedView(
        {
          ...doc,
          connections: conns.filter((_, i) => i !== idx),
        },
        (view) => {
          const wires = { ...view.wires };
          delete wires[getConnectionId(target, idx)];
          // 未命名边的键含下标；删除前一条边时，折点和抽头也要跟着改键。
          for (let i = idx + 1; i < conns.length; i++) {
            const oldId = getConnectionId(conns[i], i);
            const newId = getConnectionId(conns[i], i - 1);
            if (oldId === newId || !wires[oldId]) continue;
            wires[newId] = wires[oldId];
            delete wires[oldId];
          }
          return { ...view, wires };
        },
      );
    },
    revert: (doc) => {
      if (!removed) return doc;
      const conns = [...(doc.connections ?? [])];
      conns.splice(Math.min(removed.index, conns.length), 0, removed.conn);
      const nextDoc: SchematicDocument = { ...doc, connections: conns };
      return withUpdatedView(nextDoc, view => ({ ...view, wires: { ...previousWires } }));
    },
  };
}

export function createAddInstanceCommand(
  instance: InstanceDecl,
  placement?: NodePlacement,
): CanvasCommand {
  return {
    label: `添加实例 ${instance.instanceId}`,
    category: 'model',
    apply: (doc) => {
      const nextDoc: SchematicDocument = {
        ...doc,
        instances: [...(doc.instances ?? []), instance],
      };
      return placement
        ? updateNodePlacement(nextDoc, 'instance', instance.instanceId, placement)
        : nextDoc;
    },
    revert: (doc) =>
      withUpdatedView(
        {
          ...doc,
          instances: (doc.instances ?? []).filter((i) => i.instanceId !== instance.instanceId),
        },
        (view) => {
          const instances = { ...view.instances };
          delete instances[instance.instanceId];
          return { ...view, instances };
        },
      ),
  };
}

export function createUpdateOverridesCommand(
  instanceId: string,
  overrides: Record<string, number>,
  fidelity?: InstanceDecl['fidelity'],
): CanvasCommand {
  let prevOverrides: Record<string, number> | undefined;
  let prevFidelity: InstanceDecl['fidelity'];

  return {
    label: `更新实例覆盖 ${instanceId}`,
    category: 'model',
    apply: (doc) => {
      const instances = (doc.instances ?? []).map((inst) => {
        if (inst.instanceId !== instanceId) return inst;
        prevOverrides = inst.overrides ? { ...inst.overrides } : undefined;
        prevFidelity = inst.fidelity;
        return {
          ...inst,
          overrides: { ...overrides },
          ...(fidelity !== undefined ? { fidelity } : {}),
        };
      });
      return { ...doc, instances };
    },
    revert: (doc) => {
      const instances = (doc.instances ?? []).map((inst) => {
        if (inst.instanceId !== instanceId) return inst;
        return {
          ...inst,
          overrides: prevOverrides,
          fidelity: prevFidelity,
        };
      });
      return { ...doc, instances };
    },
  };
}

export function createAddProbeCommand(probe: ProbeDecl): CanvasCommand {
  return {
    label: `添加探针 ${probe.probeId}`,
    category: 'model',
    apply: (doc) => ({
      ...doc,
      probes: [...(doc.probes ?? []), probe],
    }),
    revert: (doc) => ({
      ...doc,
      probes: (doc.probes ?? []).filter((p) => p.probeId !== probe.probeId),
    }),
  };
}

export function createRenameProbeCommand(probeId: string, nextName: string): CanvasCommand {
  let prevName = '';
  return {
    label: `重命名探针 ${probeId}`,
    category: 'model',
    apply: (doc) => ({
      ...doc,
      probes: (doc.probes ?? []).map((p) => {
        if (p.probeId !== probeId) return p;
        prevName = p.name;
        return { ...p, name: nextName };
      }),
    }),
    revert: (doc) => ({
      ...doc,
      probes: (doc.probes ?? []).map((p) =>
        p.probeId === probeId ? { ...p, name: prevName } : p,
      ),
    }),
  };
}
