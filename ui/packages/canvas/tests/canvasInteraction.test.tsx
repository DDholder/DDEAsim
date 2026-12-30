import { explicitController, wiredFixture } from './wiredFixture.js';
import type { ReactElement } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { SchematicCanvas, type SchematicCanvasProps } from '../src/SchematicCanvas.js';
import { createEmptyDocument, DEFAULT_VIEWPORT, ensureDocumentView } from '../src/model.js';
import { getDocumentObstacleRects, hitTestDocument, pointInRect, resolveAllWorldPorts, screenToWorld, worldToScreen } from '../src/geometry.js';
import { resizeHandles, resizePlacement } from '../src/nodeResize.js';
import { validateCircuitDomain } from '../src/circuitValidation.js';
import { CommandHistory, type CanvasCommand } from '../src/history.js';
import { COMPONENT_DRAG_TYPE } from '../src/library.js';
import { routeClear } from '../src/routeGeometry.js';
import type { ConnectionEndpoint, Point } from '../src/types.js';

// 画布包仅依赖 React，无浏览器环境。单次渲染后绑定真实 JSX 事件，用记录器代替像素缓冲区。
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

function setup(options: Partial<SchematicCanvasProps> = {}, dataset: Record<string, string> = {}) {
  const doc = ensureDocumentView({
    ...createEmptyDocument('control'),
    components: [{ id: '源', type: 'Step' }, { id: '代码', type: 'CBlock' }],
    instances: [{ instanceId: '子系统', targetProjectId: 'PI', relativePath: 'pi.ddea', interfaceVersion: '1.0' }],
  });
  doc.view!.viewport = { zoom: 1.5, panX: -30, panY: 15 };
  const onExecuteCommand = vi.fn<(command: CanvasCommand) => void>();
  const props = { document: doc, onExecuteCommand, selectedIds: ['源'], ...options };
  const root = SchematicCanvas(props) as ReactElement<React.HTMLProps<HTMLDivElement>>;
  const children = root.props.children as ReactElement<{ 'data-testid'?: string }>[];
  const lookup = (id: string): ReactElement => children.find(c => c?.props?.['data-testid'] === id)!;
  const canvas = lookup('schematic-canvas'), toolbar = lookup('canvas-view-tools');
  const remove = lookup('canvas-delete-wire'), reconnect = lookup('canvas-reconnect-wire'), resetWire = lookup('canvas-reset-wire');
  const handlers = canvas.props as React.ComponentPropsWithRef<'canvas'>;
  const rect = { left: 21, top: 35, width: 800, height: 600 };
  const labels: string[] = [];
  const dots: { x: number; y: number }[] = [];
  let saveDepth = 0;
  let minSaveDepth = 0;
  const context = new Proxy({
    save: () => { saveDepth += 1; },
    restore: () => { saveDepth -= 1; minSaveDepth = Math.min(minSaveDepth, saveDepth); },
    fillText: (label: string) => labels.push(label),
    arc: (x: number, y: number, radius: number) => { if (radius === 4) dots.push({ x, y }); },
    measureText: (text: string) => ({ width: text.length * 7 }),
  }, { get: (obj, key) => Reflect.get(obj, key) ?? (() => {}) });
  const surface = { dataset, getBoundingClientRect: () => rect, getContext: () => context,
    focus: vi.fn(), setPointerCapture: vi.fn(), releasePointerCapture: vi.fn() };
  Object.assign(handlers.ref!, { current: surface });
  Object.assign(root.props.ref!, { current: surface });
  const frames: (() => void)[] = [];
  vi.stubGlobal('requestAnimationFrame', (frame: () => void) => frames.push(frame));
  vi.stubGlobal('ResizeObserver', class { observe() {} });
  effects.splice(0).forEach(run => run());
  const draw = () => {
    frames.splice(0).forEach(run => run());
    expect(minSaveDepth).toBeGreaterThanOrEqual(0);
    expect(saveDepth).toBe(0);
  };
  draw();
  const viewport = () => ({ zoom: +dataset.zoom, panX: +dataset.panX, panY: +dataset.panY });
  const doubleClick = (x: number, y: number) => {
    const screen = worldToScreen({ x, y }, viewport());
    handlers.onDoubleClick!({ clientX: rect.left + screen.x, clientY: rect.top + screen.y } as React.MouseEvent<HTMLCanvasElement>);
  };
  const clickTool = (id: string) => {
    const tools = (toolbar.props as { children: ReactElement<{ 'data-testid': string; onClick(): void }>[] }).children;
    tools.find(tool => tool.props['data-testid'] === id)!.props.onClick();
    draw();
  };
  const key = (key: string, modal = false) => root.props.onKeyDown!({
    key, preventDefault: vi.fn(), currentTarget: { ownerDocument: { querySelector: () => modal ? {} : null } },
  } as unknown as React.KeyboardEvent<HTMLDivElement>);
  const drop = (type: string) => {
    const ev = { clientX: rect.left + 157, clientY: rect.top + 234, preventDefault: vi.fn(),
      dataTransfer: { types: [COMPONENT_DRAG_TYPE], getData: (name: string) => name === COMPONENT_DRAG_TYPE ? type : '' } };
    handlers.onDragOver!(ev as unknown as React.DragEvent<HTMLCanvasElement>);
    handlers.onDrop!(ev as unknown as React.DragEvent<HTMLCanvasElement>);
    return ev.preventDefault;
  };
  const click = () => handlers.onPointerDown!({ clientX: rect.left + 157, clientY: rect.top + 234 } as React.PointerEvent<HTMLCanvasElement>);
  const pointer = (x: number, y: number, extra: Record<string, unknown> = {}) => {
    const pt = worldToScreen({ x, y }, viewport());
    return { currentTarget: surface, clientX: rect.left + pt.x, clientY: rect.top + pt.y, pointerId: 1, ...extra } as unknown as React.PointerEvent<HTMLCanvasElement>;
  };
  return { doubleClick, clickTool, key, onExecuteCommand, doc: props.document, viewport, labels, dots, drop, click, dataset,
    remove, reconnect, resetWire, pointer, handlers, surface, lookup };
}

type DrawnWire = { from: ConnectionEndpoint; to: ConnectionEndpoint; path: Point[] };

/** 检查两条引线没有共线覆盖，再优先点击元件间并排引线的可见竖段。 */
function separateLeadPoints(view: ReturnType<typeof setup>, first: DrawnWire, second: DrawnWire) {
  const obstacles = getDocumentObstacleRects(view.doc);
  const segments = ({ path }: DrawnWire) => path.slice(1).map((b, i) => {
    const a = path[i], horizontal = a.y === b.y;
    const along = horizontal ? 'x' : 'y';
    const min = Math.min(a[along], b[along]), max = Math.max(a[along], b[along]);
    const middle = screenToWorld({ x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 }, view.viewport());
    return { horizontal, at: horizontal ? a.y : a.x, min, max, length: max - min, middle };
  });
  const pair = [segments(first), segments(second)];
  for (const a of pair[0]) for (const b of pair[1]) {
    if (a.horizontal === b.horizontal && a.at === b.at) {
      expect(Math.min(a.max, b.max) - Math.max(a.min, b.min)).toBeLessThanOrEqual(0);
    }
  }
  return pair.map(parts => {
    const target = parts.sort((a, b) => Number(a.horizontal) - Number(b.horizontal) || b.length - a.length)
      .find(s => !obstacles.some(rect => pointInRect(s.middle, rect, 10)));
    expect(target).toBeDefined();
    return target!.middle;
  });
}

describe('原理图画布交互', () => {
  it('删除对外标签前提示上一级端口会失效，确认后才提交删除命令', () => {
    const document = ensureDocumentView({ ...createEmptyDocument('control'),
      components: [{ id: 'A', type: 'SignalInput', tagName: '参考值' }] });
    const canvas = setup({ document, selectedIds: ['A'] });
    const dialog = canvas.lookup('delete-boundary-confirm').props as {
      ref: { current: unknown }; children: ReactElement<{ children: ReactElement<{ onClick(): void }>[] }>[];
    };
    const showModal = vi.fn(), close = vi.fn();
    dialog.ref.current = { showModal, close };
    canvas.key('Delete');
    expect(canvas.labels).toContain('参考值');
    expect(showModal).toHaveBeenCalledOnce();
    expect(canvas.onExecuteCommand).not.toHaveBeenCalled();
    dialog.children.find(c => c.type === 'form')!.props.children[1].props.onClick();
    expect(close).toHaveBeenCalledOnce();
    expect(canvas.onExecuteCommand.mock.calls[0][0].apply(document).components).toEqual([]);
  });

  it('拖动旋转后电压表的右下角，固定对角，引脚、命中和路由边界随尺寸更新，只提交一次', () => {
    const document = explicitController();
    document.view!.viewport = { zoom: 1.5, panX: 90, panY: -30 };
    document.view!.components.VM = { x: 850, y: 380, rotation: 90 };
    const { handlers, pointer, onExecuteCommand, labels } = setup({ document, selectedIds: ['VM'] });
    expect(labels).toContain('V');
    handlers.onPointerDown!(pointer(870, 406, { button: 0 }));
    handlers.onPointerMove!(pointer(877, 410));
    handlers.onPointerMove!(pointer(890, 446));
    expect(onExecuteCommand).not.toHaveBeenCalled();
    handlers.onPointerUp!(pointer(890, 446));
    expect(onExecuteCommand).toHaveBeenCalledOnce();
    const history = new CommandHistory(document);
    history.pushCommand(onExecuteCommand.mock.calls[0][0]);
    expect(history.getState().modelRevision).toBe(0);
    const after = history.getDocument();
    expect(after.view!.components.VM).toEqual({ x: 860, y: 400, width: 92, height: 60, rotation: 90 });
    expect(getDocumentObstacleRects(after)).toContainEqual({ x: 830, y: 354, width: 60, height: 92 });
    expect(hitTestDocument(after, { x: 884, y: 425 }, new Map())).toEqual({ kind: 'component', id: 'VM' });
    expect(resolveAllWorldPorts(after).filter(p => p.resolved.ownerId === 'VM').map(p => p.position))
      .toEqual([{ x: 875, y: 354 }, { x: 845, y: 354 }, { x: 860, y: 446 }]);
    expect(after.connections).toEqual(document.connections);
    history.undo();
    expect(history.getDocument().view).toEqual(document.view);
    history.redo();
    expect(history.getDocument().view).toEqual(after.view);
  });

  it('控制块与子系统四角均可等比缩放，取消或只读时不提交尺寸', () => {
    const document = setup().doc;
    for (const id of ['源', '代码', '子系统']) {
      const handles = resizeHandles(document, [id]);
      expect(handles).toHaveLength(4);
      for (const handle of handles) {
        const { dx, dy, rect } = handle;
        const next = resizePlacement(handle, { x: dx * 36, y: dy * 20 }, true);
        expect(next.width! / next.height!).toBeCloseTo(rect.width / rect.height);
        expect(next.x - dx * next.width! / 2).toBeCloseTo(handle.x - dx * rect.width);
        expect(next.y - dy * next.height! / 2).toBeCloseTo(handle.y - dy * rect.height);
        const min = resizePlacement(handle, { x: -dx * 500, y: -dy * 500 }, false);
        expect(min.width).toBeGreaterThan(0);
        expect(min.height).toBeGreaterThan(0);
      }
    }
    const { x, y } = resizeHandles(document, ['源'])[0];
    for (const readOnly of [true, false]) {
      const view = setup({ document, readOnly });
      view.handlers.onPointerDown!(view.pointer(x, y, { button: 0 }));
      view.handlers.onPointerMove!(view.pointer(x - 40, y - 20));
      view.handlers.onPointerUp!(view.pointer(x - 40, y - 20, { type: readOnly ? 'pointerup' : 'pointercancel' }));
      expect(view.onExecuteCommand).not.toHaveBeenCalled();
    }
  });

  it('缩放和平移后从空白处反向框选，整组旋转或删除各只需撤销一次', () => {
    const doc = setup().doc;
    doc.view!.instances['子系统'] = { x: 480, y: 120 };
    doc.view!.components['代码'].rotation = 90;
    doc.connections = [{ id: '内部线', from: { instanceId: '源', portId: 'out' }, to: { instanceId: '代码', portId: 'in' } }];
    const onSelectionChange = vi.fn();
    const view = setup({ document: doc, selectedIds: [], onSelectionChange });
    expect(view.handlers.title).toContain('Ctrl + Shift');
    view.handlers.onPointerDown!(view.pointer(396, 210, { button: 0, shiftKey: true }));
    view.handlers.onPointerMove!(view.pointer(48, 35));
    expect(onSelectionChange).not.toHaveBeenCalled();
    view.handlers.onPointerUp!(view.pointer(48, 35));
    expect(onSelectionChange).toHaveBeenCalledExactlyOnceWith(['源', '代码']);
    expect(view.onExecuteCommand).not.toHaveBeenCalled();
    const selectedIds = onSelectionChange.mock.calls[0][0];
    for (const action of ['r', 'Delete']) {
      const history = new CommandHistory(doc);
      const before = history.getDocument();
      const group = setup({ document: before, selectedIds });
      group.key(action);
      expect(group.onExecuteCommand).toHaveBeenCalledOnce();
      history.pushCommand(group.onExecuteCommand.mock.calls[0][0]);
      const after = history.getDocument();
      expect(history.getState().undoStack).toHaveLength(1);
      expect(after.instances).toEqual(doc.instances);
      if (action === 'r') {
        expect(after.view!.components).toMatchObject({
          源: { x: 120, y: 120, rotation: 90 }, 代码: { x: 320, y: 120, rotation: 180 },
        });
        expect(after.connections).toEqual(doc.connections);
        expect(history.getState().modelRevision).toBe(0);
      } else {
        expect(after.components).toEqual([]);
        expect(after.connections).toEqual([]);
      }
      history.undo();
      expect(history.getDocument()).toEqual(before);
      history.redo();
      expect(history.getDocument()).toEqual(after);
    }
  });

  it('Ctrl + Shift 追加框选且去重，Shift 点选依然切换，取消与失焦不替换选区', () => {
    const select = vi.fn();
    const view = setup({ selectedIds: ['子系统', '源'], onSelectionChange: select });
    const begin = () => view.handlers.onPointerDown!(view.pointer(48, 35, { button: 0, ctrlKey: true, shiftKey: true }));
    const end = view.pointer(396, 210);
    begin();
    view.handlers.onPointerMove!(end);
    view.key('Escape');
    view.handlers.onPointerUp!(end);
    begin();
    view.handlers.onPointerCancel!(view.pointer(396, 210, { type: 'pointercancel' }));
    begin();
    view.handlers.onLostPointerCapture!(end);
    view.handlers.onPointerUp!(end);
    begin();
    view.handlers.onPointerUp!(view.pointer(49, 36));
    expect(select).not.toHaveBeenCalled();
    begin();
    view.handlers.onPointerUp!(end);
    expect(select).toHaveBeenLastCalledWith(['子系统', '源', '代码']);
    view.handlers.onPointerDown!(view.pointer(120, 120, { shiftKey: true, button: 0 }));
    expect(select).toHaveBeenLastCalledWith(['子系统']);
    expect(view.onExecuteCommand).not.toHaveBeenCalled();
  });

  it('只读允许框选检查，阻止旋转及删除。普通左键、中键和 Alt 拖动仍然平移', () => {
    const select = vi.fn();
    const view = setup({ readOnly: true, selectedIds: ['源', '代码'], onSelectionChange: select });
    view.handlers.onPointerDown!(view.pointer(48, 35, { button: 0, shiftKey: true }));
    view.handlers.onPointerMove!(view.pointer(210, 210));
    view.handlers.onPointerUp!(view.pointer(210, 210));
    expect(select).toHaveBeenCalledExactlyOnceWith(['源']);
    view.key('r');
    view.key('Delete');
    expect(view.onExecuteCommand).not.toHaveBeenCalled();
    for (const options of [{ button: 0 }, { button: 1, shiftKey: true }, { button: 0, altKey: true }]) {
      const pan = setup();
      pan.handlers.onPointerDown!(pan.pointer(48, 35, options));
      pan.handlers.onPointerMove!(pan.pointer(68, 65));
      pan.handlers.onPointerUp!(pan.pointer(68, 65));
      expect(pan.onExecuteCommand).toHaveBeenCalledOnce();
      const command = pan.onExecuteCommand.mock.calls[0][0];
      expect(command.category).toBe('view');
      expect(command.apply(pan.doc).view!.viewport).toMatchObject({ panX: 0, panY: 60, zoom: 1.5 });
    }
  });

  it('画布按编辑图拒绝直接短接两个命名网，重复反向接线不写历史', () => {
    const doc = ensureDocumentView({
      ...createEmptyDocument('circuit'),
      components: [{ id: 'A', type: 'R', p: 'in' }, { id: 'B', type: 'R', p: 'out' }],
      connections: [{ id: 'shared', from: { instanceId: 'A', portId: 'n' }, to: { instanceId: 'B', portId: 'n' } }],
    });
    const view = setup({ document: doc, selectedIds: [] });
    const at = (owner: string, port: string) => {
      const p = resolveAllWorldPorts(doc).find(p => p.resolved.ownerId === owner && p.resolved.port.portId === port)!;
      return view.pointer(p.position.x, p.position.y);
    };
    for (const id of ['p', 'n']) {
      view.handlers.onPointerDown!(at('B', id));
      view.handlers.onPointerUp!(at('A', id));
    }
    expect(view.onExecuteCommand).not.toHaveBeenCalled();
    view.handlers.onPointerDown!(at('A', 'p'));
    view.handlers.onPointerUp!(at('B', 'n'));
    expect(view.onExecuteCommand).toHaveBeenCalledOnce();
  });

  it('多选移动保留相对间距，释放只提交一次，取消不产生历史', () => {
    for (const end of ['pointerup', 'pointercancel', 'Escape']) {
      const { handlers, pointer, key, onExecuteCommand, doc } = setup({ selectedIds: ['源', '代码'] });
      handlers.onPointerDown!(pointer(120, 120));
      handlers.onPointerMove!(pointer(140, 140));
      handlers.onPointerMove!(pointer(160, 160));
      expect(onExecuteCommand).not.toHaveBeenCalled();
      if (end === 'Escape') key(end);
      handlers.onPointerUp!(pointer(160, 160, { type: end }));
      expect(onExecuteCommand).toHaveBeenCalledTimes(end === 'pointerup' ? 1 : 0);
      if (end !== 'pointerup') continue;
      const [move] = onExecuteCommand.mock.calls[0];
      expect(move.category).toBe('view');
      expect(move.apply(doc).view!.components).toMatchObject({
        源: { x: 160, y: 160 }, 代码: { x: 360, y: 160 },
      });
    }
  });
  it('多选删除元件和实例只提交一次，包含不可删除的工程端口时整组保持', () => {
    const { key, onExecuteCommand, doc } = setup({ selectedIds: ['源', '代码'] });
    key('Delete');
    expect(onExecuteCommand).toHaveBeenCalledTimes(1);
    const [remove] = onExecuteCommand.mock.calls[0];
    const deleted = remove.apply(doc);
    expect(deleted.components).toEqual([]);
    expect(remove.revert(deleted)).toEqual(doc);
    const batch = setup({ selectedIds: ['源', '子系统'] });
    batch.key('Delete');
    expect(batch.onExecuteCommand).toHaveBeenCalledTimes(1);
    const mixed = batch.onExecuteCommand.mock.calls[0][0];
    const result = mixed.apply(batch.doc);
    expect(result.instances).toEqual([]);
    expect(result.components?.map(c => c.id)).toEqual(['代码']);
    expect(mixed.revert(result)).toEqual(batch.doc);
    const blocked = setup({ selectedIds: ['源', 'port:系统接口'] });
    blocked.key('Delete');
    expect(blocked.onExecuteCommand).not.toHaveBeenCalled();
    const select = vi.fn();
    const denied = setup({ selectedIds: ['源', '代码'], onExecuteCommand: () => false, onSelectionChange: select });
    denied.key('Delete');
    expect(select).not.toHaveBeenCalled();
  });
  it('删除控制器实例只移除该实例、关联接线和路径覆盖，撤销完整恢复', () => {
    const document = explicitController();
    document.pathOverrides = ['ctrl_pi', 'ctrl_pi/inner', 'ctrl_pi_copy'].map(path => ({ path, overrides: { kp: 2 } }));
    document.view!.wires.sense = { waypoints: [{ x: 400, y: 200 }] };
    const canvas = setup({ document, selectedIds: ['ctrl_pi'] });
    canvas.key('Delete');
    const remove = canvas.onExecuteCommand.mock.calls[0][0];
    const next = remove.apply(document);
    expect(next.instances).toEqual([]);
    expect(next.connections?.map(w => w.id)).toEqual(['plus', 'minus', 'gate', 'ref']);
    expect(next.pathOverrides?.map(p => p.path)).toEqual(['ctrl_pi_copy']);
    expect(next.view!.instances).not.toHaveProperty('ctrl_pi');
    expect(next.view!.wires).not.toHaveProperty('sense');
    expect(remove.revert(next)).toEqual(document);
  });
  it('回流线只选中 D1 和 C1 之间的线段，删除保留两侧接线和地，撤销恢复', () => {
    const doc = wiredFixture();
    const select = (document: typeof doc, x: number, y: number) => {
      const onSelectionChange = vi.fn();
      const screen = setup({ document, onSelectionChange, selectedIds: [] });
      screen.handlers.onPointerDown!(screen.pointer(x, y));
      return onSelectionChange.mock.calls[0]?.[0]?.[0];
    };
    const key = select(doc, 407, 260);
    expect(key).toMatch(/^segment:0:/);
    expect(select(doc, 180, 260)).toBe(select(doc, 80, 243));
    expect(select(doc, 180, 260)).not.toEqual(key);
    expect(select(doc, 320, 239)).not.toEqual(key);
    expect(select(doc, 600, 260)).not.toEqual(key);
    const selected = setup({ document: doc, selectedIds: [key] });
    expect(selected.handlers).toMatchObject({ 'data-selected-segment': JSON.stringify([{ x: 320, y: 260 }, { x: 520, y: 260 }]) });
    expect(selected.remove.props).toMatchObject({ 'data-testid': 'canvas-delete-wire' });
    selected.key('Delete');
    const cut = selected.onExecuteCommand.mock.calls[0][0];
    const opened = cut.apply(doc);
    const circuit = validateCircuitDomain(opened);
    expect(circuit.valid).toBe(false);
    expect(circuit.terminalToNet['D1.p']).toBe('0');
    expect(circuit.terminalToNet['Vin.n']).toBe('0');
    expect(circuit.terminalToNet['load.n']).toBe(circuit.terminalToNet['C1.n']);
    expect(circuit.terminalToNet['load.n']).not.toBe('0');
    expect(select(opened, 407, 260)).toBeUndefined();
    expect(select(opened, 180, 260)).toBe(select(doc, 180, 260));
    expect(select(opened, 600, 260)).toBe(select(doc, 600, 260));
    expect(cut.revert(opened)).toEqual(doc);
  });

  it('缩放后按屏幕距离选线，端子与导线间双向拖动均建立同一条分支，选网不会误删元件', () => {
    const original = wiredFixture();
    original.components!.push({ id: 'R2', type: 'R', value: 12 });
    const doc = ensureDocumentView(original);
    doc.view!.components.R2 = { x: 600, y: 0, rotation: 90 };
    doc.view!.viewport = { zoom: 1.5, panX: -240, panY: 50 };
    const onSelectionChange = vi.fn();
    const { handlers, pointer, onExecuteCommand, key } = setup({ document: doc, onSelectionChange, selectedIds: ['net:out'] });
    key('Delete');
    expect(onExecuteCommand).not.toHaveBeenCalled();
    const pin = resolveAllWorldPorts(doc).find(p => p.resolved.ownerId === 'R2' && p.resolved.port.portId === 'n')!;
    const terminal = pointer(pin.position.x, pin.position.y), target = pointer(600, 104);
    handlers.onPointerDown!(target);
    handlers.onPointerUp!(target);
    expect(onSelectionChange).toHaveBeenLastCalledWith([expect.stringMatching(/^segment:out:/)]);
    handlers.onPointerDown!(terminal);
    handlers.onPointerUp!(target);
    handlers.onPointerDown!(target);
    handlers.onPointerUp!(terminal);
    expect(onExecuteCommand).toHaveBeenCalledTimes(2);
    for (const [command] of onExecuteCommand.mock.calls) {
      const added = command.apply(doc);
      const wire = added.connections!.at(-1)!;
      expect(wire.to).toEqual({ instanceId: 'R2', portId: 'n' });
      expect(added.view!.wires[wire.id!].tap).toEqual({ x: 600, y: 100 });
      const changed = setup({ document: added, onSelectionChange, selectedIds: [] });
      changed.handlers.onPointerDown!(changed.pointer(600, 75));
      expect(onSelectionChange).toHaveBeenLastCalledWith([wire.id]);
    }
  });

  it('拖放、点放采用相同的画布缩放和吸附逻辑，拒绝跨库、未知和只读拖放', () => {
    const onPlaceComponent = vi.fn();
    const { drop, click } = setup({ onPlaceComponent, activePlacementType: 'Scope' });
    expect(drop('Scope')).toHaveBeenCalledTimes(2);
    click();
    drop('R');
    drop('VariableResistor');
    drop('unknown');
    const readonly = setup({ readOnly: true, onPlaceComponent });
    expect(readonly.drop('PWM')).not.toHaveBeenCalled();
    expect(onPlaceComponent.mock.calls).toEqual([['Scope', { x: 120, y: 140 }], ['Scope', { x: 120, y: 140 }]]);
  });

  it('双击示波器交给统一编辑器，不生成隐式门极和反馈接点', () => {
    const onEditNode = vi.fn();
    const document = wiredFixture();
    document.components!.push({ id: 'scope', type: 'Scope' });
    document.view!.components.scope = { x: 940, y: 110 };
    const { doubleClick, dataset, handlers } = setup({ document, onEditNode });
    expect(handlers).toMatchObject({ 'data-drive-count': 0, 'data-sample-count': 0 });
    expect(JSON.parse(dataset.ports).filter((p: { instanceId: string }) => p.instanceId === 'scope')).toHaveLength(4);
    const pos = document.view!.components.scope;
    doubleClick(pos.x, pos.y);
    expect(onEditNode.mock.calls).toEqual([['scope']]);
  });

  it('双击元件和实例只进入统一编辑器，端子和空白不打开弹窗', () => {
    const onEditNode = vi.fn(), legacy = vi.fn();
    const { doubleClick } = setup({ onEditNode, onOpenCBlock: legacy, onOpenPeerInstance: legacy, onDoubleClickComponent: legacy });
    doubleClick(120, 120);
    doubleClick(320, 120);
    doubleClick(140, 340);
    doubleClick(168, 120);
    doubleClick(460, 300);
    expect(onEditNode.mock.calls).toEqual([['源'], ['代码'], ['子系统']]);
    expect(legacy).not.toHaveBeenCalled();
  });

  it('拖动电压表只移动相邻拐点，保存重开、撤销重做保留反馈线形状', () => {
    const document = explicitController();
    document.view!.snapToGrid = false;
    const port = (id: string, pin: string) => resolveAllWorldPorts(document)
      .find(p => p.resolved.ownerId === id && p.resolved.port.portId === pin)!.position;
    const start = port('VM', 'out'), end = port('ctrl_pi', 'vout');
    const rest = [{ x: 740, y: 430 }, { x: 630, y: 430 }, { x: 630, y: end.y }, end];
    document.view!.wires.sense = { waypoints: [start, { x: 740, y: start.y }, ...rest] };
    const view = setup({ document, selectedIds: ['VM'] });
    view.handlers.onPointerDown!(view.pointer(850, 380, { button: 0 }));
    view.handlers.onPointerMove!(view.pointer(870, 390));
    view.handlers.onPointerMove!(view.pointer(890, 400));
    view.handlers.onPointerUp!(view.pointer(890, 400));
    expect(view.onExecuteCommand).toHaveBeenCalledOnce();
    const history = new CommandHistory(document);
    history.pushCommand(view.onExecuteCommand.mock.calls[0][0]);
    const saved = JSON.parse(JSON.stringify(history.getDocument()));
    const { y } = saved.view.components.VM;
    expect(y).toBeCloseTo(400);
    const expected = [{ x: start.x + 40, y }, { x: 740, y }, ...rest];
    expect(saved.view.wires.sense.waypoints).toEqual(expected);
    const again = setup({ document: saved, selectedIds: [] }, { inspectWires: '1' });
    const lines = JSON.parse(again.dataset.wires);
    expect(lines.find((w: { to: { instanceId: string } }) => w.to.instanceId === 'ctrl_pi').path)
      .toEqual(expected.map(p => worldToScreen(p, again.viewport())));
    expect(history.getModelRevision()).toBe(0);
    history.undo();
    expect(history.getDocument()).toEqual(document);
    history.redo();
    expect(history.getDocument()).toEqual(saved);
  });

  it('框选两端一起移动时整条折线平移，其他手动线保持原样', () => {
    const document = explicitController();
    document.view!.snapToGrid = false;
    document.view!.viewport = { panX: 0, panY: 0, zoom: 1 };
    const ports = resolveAllWorldPorts(document);
    const pin = (owner: string, port: string) => ports.find(p => p.resolved.ownerId === owner && p.resolved.port.portId === port)!.position;
    const a = pin('VM', 'out'), b = pin('ctrl_pi', 'vout');
    const path = [a, { x: 720, y: a.y }, { x: 720, y: 440 }, { x: 600, y: 440 }, { x: 600, y: b.y }, b];
    document.view!.wires.sense = { waypoints: path };
    const gate = pin('P', 'out'), end = pin('Q1', 'drive');
    document.view!.wires.gate = { waypoints: [gate, { x: gate.x, y: 230 }, { x: end.x, y: 230 }, end] };
    const view = setup({ document, selectedIds: ['VM', 'ctrl_pi'] });
    view.handlers.onPointerDown!(view.pointer(850, 380, { button: 0 }));
    view.handlers.onPointerMove!(view.pointer(910, 420));
    view.handlers.onPointerUp!(view.pointer(910, 420));
    const moved = view.onExecuteCommand.mock.calls[0][0].apply(document);
    expect(moved.view!.wires.sense.waypoints).toEqual(path.map(p => ({
      x: expect.closeTo(p.x + 60, 7), y: expect.closeTo(p.y + 40, 7),
    })));
    expect(moved.view!.wires.gate).toEqual(document.view!.wires.gate);
  });

  it('同一负载两端的电压表引线可分别命中，互不遮挡', () => {
    const document = explicitController();
    document.connections!.find(w => w.id === 'minus')!.from.instanceId = 'load';
    const onSelectionChange = vi.fn();
    const canvas = setup({ document, onSelectionChange, selectedIds: [] }, { inspectWires: '1' });
    expect(validateCircuitDomain(document).diagnostics).toEqual([]);
    const wires: DrawnWire[] = JSON.parse(canvas.dataset.wires);
    const lead = (portId: string) => wires.find(w => w.to.instanceId === 'VM' && w.to.portId === portId)!;
    const [plus, minus] = separateLeadPoints(canvas, lead('p'), lead('n'));
    for (const [id, point] of [['plus', plus], ['minus', minus]] as const) {
      canvas.handlers.onPointerDown!(canvas.pointer(point.x, point.y, { button: 0 }));
      expect(onSelectionChange).toHaveBeenLastCalledWith([id]);
    }
  });

  it('普通 PWM 可编辑、移动和删除，电压表经显式信号接入控制器，电气边可断开并撤销', () => {
    const document = explicitController();
    const onEditNode = vi.fn(), onSelectionChange = vi.fn();
    const canvas = setup({ document, onEditNode, onSelectionChange, selectedIds: ['P'] });
    expect(canvas.handlers).toMatchObject({ 'data-drive-count': 1, 'data-ref-count': 1, 'data-sample-count': 1, 'data-wire-errors': 0 });
    expect(canvas.labels).not.toContain('电压反馈');
    expect(canvas.labels).toContain(document.instances![0].targetProjectId);
    expect(canvas.dataset.wires).toBeUndefined();
    expect(JSON.parse(canvas.dataset.ports).some((p: { instanceId: string }) => p.instanceId === 'self')).toBe(false);
    expect(canvas.labels).toEqual(expect.arrayContaining(['Q1 · IGBT', 'C', 'E', 'G', '+', '−']));
    expect(JSON.parse(canvas.dataset.ports)).toEqual(expect.arrayContaining([
      expect.objectContaining({ instanceId: 'P', portId: 'in', domain: 'numeric', direction: 'input' }),
      expect.objectContaining({ instanceId: 'P', portId: 'out', domain: 'electrical', role: 'terminal', direction: 'inout' }),
      expect.objectContaining({ instanceId: 'P', portId: 'ref', domain: 'electrical', role: 'terminal', direction: 'inout' }),
      expect.objectContaining({ instanceId: 'Q1', portId: 'drive', domain: 'electrical', role: 'terminal' }),
      expect.objectContaining({ instanceId: 'Q1', portId: 'p', domain: 'electrical', role: 'terminal' }),
    ]));
    canvas.key('Delete');
    const remove = canvas.onExecuteCommand.mock.calls[0][0];
    const after = remove.apply(document);
    expect(after.components?.some(c => c.id === 'P')).toBe(false);
    expect(after.connections?.map(c => c.id)).toEqual(['plus', 'minus', 'sense']);
    expect(remove.revert(after)).toEqual(document);
    canvas.doubleClick(220, 380);
    expect(onEditNode).toHaveBeenCalledWith('P');
    canvas.handlers.onPointerDown!(canvas.pointer(220, 380));
    canvas.handlers.onPointerMove!(canvas.pointer(340, 280));
    canvas.handlers.onPointerUp!(canvas.pointer(340, 280));
    expect(onSelectionChange).toHaveBeenLastCalledWith(['P']);
    const move = canvas.onExecuteCommand.mock.calls[1][0];
    expect(move.category).toBe('view');
    expect(move.apply(document).view!.components.P).toMatchObject({ x: 340, y: 280 });
    const select = setup({ document, onSelectionChange, selectedIds: [] }, { inspectWires: '1' });
    const wires: DrawnWire[] = JSON.parse(select.dataset.wires);
    expect(wires).toHaveLength(6);
    const lead = (portId: string) => wires.find(w => w.from.instanceId === 'P' && w.from.portId === portId)!;
    const ref = lead('ref');
    expect(ref.to).toEqual({ instanceId: 'Q1', portId: 'n' });
    const pin = resolveAllWorldPorts(document).find(p => p.resolved.ownerId === 'P' && p.resolved.port.portId === 'ref')!;
    expect(ref.path).toContainEqual(worldToScreen(pin.position, select.viewport()));
    const [gate, referencePoint] = separateLeadPoints(select, lead('out'), ref);
    select.handlers.onPointerDown!(select.pointer(gate.x, gate.y, { button: 0 }));
    expect(select.surface.focus).toHaveBeenCalledOnce();
    expect(onSelectionChange).toHaveBeenLastCalledWith(['gate']);
    select.handlers.onPointerDown!(select.pointer(referencePoint.x, referencePoint.y, { button: 0 }));
    expect(onSelectionChange).toHaveBeenLastCalledWith(['ref']);
    const reference = setup({ document, selectedIds: ['ref'] });
    (reference.remove.props as { onClick(): void }).onClick();
    const removeRef = reference.onExecuteCommand.mock.calls[0][0];
    const withoutRef = removeRef.apply(document);
    expect(setup({ document: withoutRef }).handlers).toMatchObject({ 'data-drive-count': 1, 'data-ref-count': 0 });
    expect(removeRef.revert(withoutRef)).toEqual(document);
    const wire = setup({ document, selectedIds: ['gate'] });
    wire.key('Backspace');
    wire.key('Delete');
    (wire.remove.props as { onClick(): void }).onClick();
    expect(wire.onExecuteCommand).toHaveBeenCalledTimes(3);
    for (const [command] of wire.onExecuteCommand.mock.calls) {
      const disconnected = command.apply(document);
      expect(disconnected.connections).toHaveLength(5);
      expect(setup({ document: disconnected }).handlers).toMatchObject({ 'data-drive-count': 0, 'data-ref-count': 1 });
      expect(command.revert(disconnected)).toEqual(document);
    }
  });

  it('库 PWM 标明正负极和幅值，兼容旧触发器，不覆盖旋转后的引脚', () => {
    const document = ensureDocumentView({ ...createEmptyDocument('circuit'), components: [
      { id: 'P1', type: 'PWM', switchFrequency: 1000 },
      { id: 'P2', type: 'PWM', switchFrequency: 1000, gateVoltage: 12 },
      { id: 'P3', type: 'PWM' }, { id: 'Q2', type: 'IGBT' },
    ] });
    document.view!.components.P1.rotation = 90;
    const { labels } = setup({ document, selectedIds: [] });
    expect(labels).toEqual(expect.arrayContaining(['15 V', '12 V', 'Q2 · IGBT', 'C', 'E', 'G']));
    expect(labels.filter(label => label === '+')).toHaveLength(2);
    expect(labels.filter(label => label === '−')).toHaveLength(2);
  });

  it('未传统一编辑器时保留三个原有双击入口', () => {
    const onOpenCBlock = vi.fn(), onOpenPeerInstance = vi.fn(), onDoubleClickComponent = vi.fn();
    const { doubleClick, doc } = setup({ onOpenCBlock, onOpenPeerInstance, onDoubleClickComponent });
    doubleClick(120, 120);
    doubleClick(320, 120);
    doubleClick(140, 340);
    expect(onDoubleClickComponent).toHaveBeenCalledWith(doc.components![0]);
    expect(onOpenCBlock).toHaveBeenCalledWith(doc.components![1]);
    expect(onOpenPeerInstance).toHaveBeenCalledWith(doc.instances![0]);
  });

  it('缩放保持视图中心，适应视图回到自动布局，所有命令只改视图', () => {
    const { doc, clickTool, onExecuteCommand } = setup();
    for (const id of ['canvas-zoom-out', 'canvas-zoom-in', 'canvas-zoom-reset', 'canvas-fit']) clickTool(id);
    const views = onExecuteCommand.mock.calls.map(([command]) => {
      expect(command.category).toBe('view');
      return command.apply(doc).view!.viewport;
    });
    expect(views.map(v => +v.zoom.toFixed(2))).toEqual([1.25, 1.8, 1, 1]);
    const center = { x: 400, y: 300 };
    for (const view of views.slice(0, 3)) {
      const world = screenToWorld(center, view);
      const initial = screenToWorld(center, doc.view!.viewport);
      expect(world.x).toBeCloseTo(initial.x);
      expect(world.y).toBeCloseTo(initial.y);
    }
    expect(views[3]).toEqual(DEFAULT_VIEWPORT);
  });

  it('再次适配重算移动后的边界并纳入远端折线，重绘后的命中仍准确', () => {
    const document = ensureDocumentView({ ...createEmptyDocument('control'),
      components: [{ id: '源', type: 'Step' }, { id: '放大', type: 'Gain' }],
      connections: [{ id: '线', from: { instanceId: '源', portId: 'out' }, to: { instanceId: '放大', portId: 'in' } }],
    });
    document.view!.wires['线'] = { waypoints: [{ x: 168, y: 120 }, { x: 168, y: 1400 }, { x: 272, y: 1400 }, { x: 272, y: 120 }] };
    const onEditNode = vi.fn();
    const { clickTool, viewport, doubleClick } = setup({ document, onEditNode });
    expect(worldToScreen({ x: 272, y: 1400 }, viewport()).y).toBeLessThan(600);
    document.view!.components['放大'].x = 3000;
    clickTool('canvas-fit');
    expect(worldToScreen({ x: 3000, y: 120 }, viewport()).x).toBeLessThan(800);
    doubleClick(3000, 120);
    expect(onEditNode).toHaveBeenCalledWith('放大');
  });

  it('弹窗开启时不旋转或删除选中元件', () => {
    const { key, onExecuteCommand } = setup();
    key('r', true);
    key('Delete', true);
    expect(onExecuteCommand).not.toHaveBeenCalled();
    key('r');
    expect(onExecuteCommand).toHaveBeenCalledOnce();
    const disabled = setup({ shortcutsDisabled: true });
    disabled.key('Delete');
    expect(disabled.onExecuteCommand).not.toHaveBeenCalled();
  });

  it('可变电阻仅在电路库可放置，阻值源标注数值和阶跃时刻，选线删除后标注随之消失', () => {
    const original = wiredFixture();
    original.components = original.components!.filter((c: { id: string }) => c.id !== 'load');
    original.components.push({ id: 'load', type: 'VariableResistor', p: 'out', n: '0' },
      { id: 'step', type: 'Step', initialValue: 12, finalValue: 6, stepTime: 0.005 });
    original.connections!.push({ id: 'wire', from: { instanceId: 'step', portId: 'out' }, to: { instanceId: 'load', portId: 'resistance' } });
    const document = ensureDocumentView(original);
    document.view!.components.step = { x: 820, y: 180, rotation: 180 };
    const onPlaceComponent = vi.fn(), onSelectionChange = vi.fn();
    const canvas = setup({ document, onPlaceComponent, onSelectionChange, selectedIds: [] });
    expect(canvas.labels).toEqual(expect.arrayContaining(['Ω', '12 Ω → 6 Ω', 't = 5 ms']));
    expect(JSON.parse(canvas.dataset.ports)).toContainEqual(expect.objectContaining({ instanceId: 'load', portId: 'resistance' }));
    canvas.drop('VariableResistor');
    expect(onPlaceComponent).toHaveBeenCalledWith('VariableResistor', expect.any(Object));
    canvas.handlers.onPointerDown!(canvas.pointer(736, 180));
    expect(onSelectionChange).toHaveBeenLastCalledWith(['wire']);
    const selected = setup({ document, selectedIds: ['wire'] });
    selected.key('Delete');
    const detached = selected.onExecuteCommand.mock.calls[0][0].apply(document);
    expect(setup({ document: detached }).labels).not.toContain('t = 5 ms');
    document.components![document.components!.length - 1] = { id: 'step', type: 'Constant', value: 8 };
    expect(setup({ document }).labels).toContain('8 Ω');
    for (const type of ['Ramp', 'SineWave']) {
      document.components![document.components!.length - 1] = { id: 'step', type };
      const dynamic = setup({ document });
      expect(dynamic.handlers).toMatchObject({ 'data-wire-errors': 0 });
      expect(dynamic.labels).not.toContain('—');
      expect(dynamic.labels).not.toContain('8 Ω');
    }
  });

  it('信号源以图形表达，常驻标签不重复端口和类型名', () => {
    const sources = ['Constant', 'Step', 'Ramp', 'SineWave', 'PulseGenerator', 'TriangleWave', 'Sawtooth', 'Clock'];
    const components = sources.map((type, i) => ({ type, id: `源${i}` }));
    const { labels } = setup({ document: ensureDocumentView({ ...createEmptyDocument('control'), components }) });
    expect(labels).toEqual(components.map(c => c.id));
  });

  it('选中派生电气线支持拖段微调、拐角 2D 拖动、Shift 精细微调、Ctrl 折弯、方向键微调与重置走线', () => {
    const doc = wiredFixture();
    const selectAt = (document: typeof doc, x: number, y: number) => {
      const onSelectionChange = vi.fn();
      const s = setup({ document, onSelectionChange, selectedIds: [] });
      s.handlers.onPointerDown!(s.pointer(x, y));
      return onSelectionChange.mock.calls[0]?.[0]?.[0] as string;
    };
    const key = selectAt(doc, 410, 260);
    expect(key).toMatch(/^segment:0:/);

    const cancelled = setup({ document: doc, selectedIds: [key] });
    cancelled.handlers.onPointerDown!(cancelled.pointer(420, 260));
    cancelled.handlers.onPointerMove!(cancelled.pointer(420, 295));
    cancelled.handlers.onPointerCancel!(cancelled.pointer(420, 295, { type: 'pointercancel' }));
    expect(cancelled.onExecuteCommand).not.toHaveBeenCalled();

    // 1. 直接拖动中点手柄（默认细网格 5）
    const selected = setup({ document: doc, selectedIds: [key] });
    selected.handlers.onPointerDown!(selected.pointer(420, 260));
    selected.handlers.onPointerMove!(selected.pointer(420, 293));
    selected.handlers.onPointerUp!(selected.pointer(420, 293));
    const dragCmd = selected.onExecuteCommand.mock.calls[0][0];
    expect(dragCmd.category).toBe('view');
    const draggedDoc = dragCmd.apply(doc);
    const routePath = (d: typeof doc) => d.view!.routeGraphs!['electrical:0'].edges.find(e => e.id === key)!.path;
    // 两个自由接点随母线一起移动，不再在原接点上留下 U 型补丁。
    expect(routePath(draggedDoc)).toEqual([{ x: 320, y: 295 }, { x: 520, y: 295 }]);

    // 2. Shift 精细微调（1 单位）
    const fineSel = setup({ document: doc, selectedIds: [key] });
    fineSel.handlers.onPointerDown!(fineSel.pointer(420, 260));
    fineSel.handlers.onPointerMove!(fineSel.pointer(420, 293, { shiftKey: true }));
    fineSel.handlers.onPointerUp!(fineSel.pointer(420, 293));
    const fineDoc = fineSel.onExecuteCommand.mock.calls[0][0].apply(doc);
    expect(routePath(fineDoc)[0].y).toBe(293);

    // 4. Ctrl + 拖动创建 Z 型折弯（靠近同网 GND 引脚 y=284 时自动磁吸对齐）
    const splitSel = setup({ document: doc, selectedIds: [key] });
    splitSel.handlers.onPointerDown!(splitSel.pointer(370, 260, { ctrlKey: true }));
    splitSel.handlers.onPointerMove!(splitSel.pointer(370, 285));
    splitSel.handlers.onPointerUp!(splitSel.pointer(370, 285));
    const splitDoc = splitSel.onExecuteCommand.mock.calls[0][0].apply(doc);
    expect(routePath(splitDoc)).toEqual([
      { x: 320, y: 260 },
      { x: 330, y: 260 },
      { x: 330, y: 284 },
      { x: 410, y: 284 },
      { x: 410, y: 260 },
      { x: 520, y: 260 },
    ]);

    // 接地引线仍只有一份，不把局部折弯叠到已有的竖线上。
    const overlap = splitDoc.view!.routeGraphs!['electrical:0'].edges.flatMap(e =>
      e.path.slice(1).filter((p, i) => p.x === 320 && e.path[i].x === 320 &&
        Math.min(p.y, e.path[i].y) <= 272 && Math.max(p.y, e.path[i].y) >= 272));
    expect(overlap).toHaveLength(1);

    // 3. Ctrl 折弯后的内部拐角仍支持 2D 拖动。
    const cornerSel = setup({ document: splitDoc, selectedIds: [key] });
    cornerSel.handlers.onPointerDown!(cornerSel.pointer(330, 284));
    cornerSel.handlers.onPointerMove!(cornerSel.pointer(342, 312));
    cornerSel.handlers.onPointerUp!(cornerSel.pointer(342, 312));
    const cornerDoc = cornerSel.onExecuteCommand.mock.calls[0][0].apply(splitDoc);
    expect(routePath(cornerDoc)).toContainEqual({ x: 340, y: 310 });

    // 5. 方向键微调（默认 5，Shift+方向键 1）
    const arrowSel = setup({ document: draggedDoc, selectedIds: [key] });
    arrowSel.handlers.onPointerDown!(arrowSel.pointer(420, 295));
    arrowSel.onExecuteCommand.mockClear();
    const arrowEvent = (k: string, shiftKey = false) =>
      (SchematicCanvas({ document: draggedDoc, selectedIds: [key], onExecuteCommand: arrowSel.onExecuteCommand }) as ReactElement<React.HTMLProps<HTMLDivElement>>)
        .props.onKeyDown!({
          key: k,
          shiftKey,
          preventDefault: vi.fn(),
          currentTarget: { ownerDocument: { querySelector: () => null } },
        } as unknown as React.KeyboardEvent<HTMLDivElement>);
    arrowEvent('ArrowDown', false);
    expect(routePath(arrowSel.onExecuteCommand.mock.calls[0][0].apply(draggedDoc))[0].y).toBe(300);
    arrowEvent('ArrowUp', true);
    expect(routePath(arrowSel.onExecuteCommand.mock.calls[1][0].apply(draggedDoc))[0].y).toBe(294);

    // 6. 重置走线按钮与撤销/重做
    const withCustom = setup({ document: splitDoc, selectedIds: [key] });
    expect(withCustom.resetWire?.props).toMatchObject({ 'data-testid': 'canvas-reset-wire' });
    (withCustom.resetWire.props as { onClick(): void }).onClick();
    const resetCmd = withCustom.onExecuteCommand.mock.calls[0][0];
    const resetDoc = resetCmd.apply(splitDoc);
    expect(routePath(resetDoc)).toEqual([{ x: 320, y: 260 }, { x: 520, y: 260 }]);
    expect(resetCmd.revert(resetDoc)).toEqual(splitDoc);
  });

  it.each([0, 1e-10])('重开手动走线后，竖直重合段只在实际三通处画点，坐标误差 %s', offset => {
    const doc = wiredFixture();
    doc.components!.push({ id: 'R2', type: 'R', value: 12 });
    doc.view!.components.R2 = { x: 770, y: 116 };
    const to = { instanceId: 'R2', portId: 'p' };
    const end = resolveAllWorldPorts(doc).find(p => p.resolved.ownerId === 'R2' && p.resolved.port.portId === 'p')!.position;
    const tap = { x: 520, y: 116 };
    const junction = { x: 520, y: 100 };
    doc.connections!.push({ id: 'spur', from: { instanceId: 'L1', portId: 'n' }, to });
    doc.view!.wires.spur = { tap, waypoints: [{ x: tap.x + offset, y: tap.y }, junction, { x: end.x, y: junction.y }, end] };
    const { dots } = setup({ document: JSON.parse(JSON.stringify(doc)), selectedIds: [] });
    expect(dots.filter(p => Math.abs(p.x - tap.x) < 1e-6 && p.y >= 100 && p.y <= 116)).toEqual([junction]);
  });

  it('手动把支路线段移到母线上后，直线上的旧抽头不留圆点，真正的交汇点只画一次', () => {
    const doc = wiredFixture();
    doc.components!.push({ id: 'R2', type: 'R', value: 12 });
    doc.view!.components.R2 = { x: 536, y: 0, rotation: 90 };
    const tap = { x: 536, y: 100 };
    const junction = { x: 520, y: 100 };
    const to = { instanceId: 'R2', portId: 'n' };
    const end = resolveAllWorldPorts(doc).find(p => p.resolved.ownerId === 'R2' && p.resolved.port.portId === 'n')!.position;
    doc.connections!.push({ id: 'spur', from: { instanceId: 'L1', portId: 'n' }, to });
    doc.view!.wires.spur = { tap, waypoints: [tap, end] };
    const view = setup({ document: doc, selectedIds: ['spur'] });
    const mid = (tap.y + end.y) / 2;
    view.handlers.onPointerDown!(view.pointer(tap.x, mid));
    view.handlers.onPointerMove!(view.pointer(junction.x, mid));
    view.handlers.onPointerUp!(view.pointer(junction.x, mid));
    const command = view.onExecuteCommand.mock.calls[0][0];
    const moved = command.apply(doc);
    expect(moved.view!.wires.spur.waypoints).toContainEqual(junction);
    expect(moved.view!.wires.spur.tap).toEqual(junction);
    expect(moved.connections).toEqual(doc.connections);
    const saved = JSON.parse(JSON.stringify(moved));
    const { dots } = setup({ document: saved, selectedIds: [] });
    expect(dots).not.toContainEqual(tap);
    expect(dots.filter(p => p.x === junction.x && p.y === junction.y)).toEqual([junction]);
    expect(setup({ document: command.revert(moved), selectedIds: [] }).dots).toContainEqual(tap);
  });

  it('拖动 T 型分支首段时抽头沿母线平滑滑动，重置走线保留抽头', () => {
    const raw = wiredFixture();
    raw.components!.push({ id: 'R2', type: 'R', value: 12 });
    const doc = ensureDocumentView(raw);
    doc.view!.components.R2 = { x: 600, y: 0, rotation: 90 };
    doc.connections!.push({ id: 'tap_r2', from: { instanceId: 'L1', portId: 'n' }, to: { instanceId: 'R2', portId: 'n' } });
    doc.view!.wires.tap_r2 = { waypoints: [], tap: { x: 600, y: 100 } };

    const view = setup({ document: doc, selectedIds: ['tap_r2'] });
    view.handlers.onPointerDown!(view.pointer(600, 72));
    view.handlers.onPointerMove!(view.pointer(578, 72));
    expect(view.onExecuteCommand).not.toHaveBeenCalled();
    view.handlers.onPointerUp!(view.pointer(578, 72));
    const slideCmd = view.onExecuteCommand.mock.calls[0][0];
    const slidDoc = slideCmd.apply(doc);
    expect(slidDoc.view!.wires.tap_r2.tap).toEqual({ x: 580, y: 100 });
    expect(slidDoc.view!.wires.tap_r2.waypoints[0]).toEqual({ x: 580, y: 100 });

    const withCustom = setup({ document: slidDoc, selectedIds: ['tap_r2'] });
    (withCustom.resetWire.props as { onClick(): void }).onClick();
    const resetDoc = withCustom.onExecuteCommand.mock.calls[0][0].apply(slidDoc);
    expect(resetDoc.view!.wires.tap_r2).toEqual({ waypoints: [], tap: { x: 580, y: 100 } });
  });

  it('放大后把两个三通间下沉 3 单位的横线对齐左臂，消除短折角且不误报固定端', async () => {
    const pin = (instanceId: string, portId = 'n') => ({ instanceId, portId });
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: ['L', 'R', 'A', 'B'].map(id => ({ id, type: 'R', value: 10 })),
      connections: [
        { id: 'bus', from: pin('L'), to: pin('R', 'p') },
        { id: 'left', from: pin('L'), to: pin('A') },
        { id: 'right', from: pin('L'), to: pin('B') },
      ],
    });
    doc.view!.viewport = { zoom: 4, panX: -200, panY: -100 };
    doc.view!.components = {
      L: { x: -10, y: 100 }, R: { x: 310, y: 95 },
      A: { x: 100, y: 0, rotation: 90 }, B: { x: 200, y: 0, rotation: 90 },
    };
    const ports = resolveAllWorldPorts(doc);
    const end = (id: string) => ports.find(p => p.resolved.ownerId === id && p.resolved.port.portId === (id === 'R' ? 'p' : 'n'))!.position;
    const a = { x: 100, y: 100 }, b = { x: 200, y: 95 };
    const low = [{ x: 100, y: 103 }, { x: 200, y: 103 }];
    doc.view!.wires = {
      bus: { waypoints: [end('L'), a, ...low, b, end('R')] },
      left: { tap: a, waypoints: [a, end('A')] }, right: { tap: b, waypoints: [b, end('B')] },
    };
    const onSelectionChange = vi.fn();
    const initial = setup({ document: doc, selectedIds: [], onSelectionChange });
    expect(initial.dots).toEqual(expect.arrayContaining([a, b]));
    initial.handlers.onPointerDown!(initial.pointer(150, 103));
    const selectedIds = onSelectionChange.mock.calls[0][0];
    const state = vi.spyOn(await import('react'), 'useState');
    try {
      const view = setup({ document: doc, selectedIds });
      view.handlers.onPointerDown!(view.pointer(150, 103));
      view.handlers.onPointerMove!(view.pointer(150, 100));
      expect(view.onExecuteCommand).not.toHaveBeenCalled();
      view.handlers.onPointerUp!(view.pointer(150, 100));
      // 单次渲染夹具不会自动重绘提示，按初始值收集所有文本状态的更新，不依赖 Hook 顺序。
      const hints = state.mock.results.flatMap(({ value }) => {
        const [initial, update] = value;
        return initial === '' && vi.isMockFunction(update) ? update.mock.calls.map(([text]) => text) : [];
      });
      expect(hints).toContain('');
      expect(hints.filter(Boolean)).toEqual([]);
      expect(view.onExecuteCommand).toHaveBeenCalledTimes(1);
      const history = new CommandHistory(doc);
      history.pushCommand(view.onExecuteCommand.mock.calls[0][0]);
      const moved = history.getDocument();
      expect(history.getState().undoStack).toHaveLength(1);
      expect(moved.connections).toEqual(doc.connections);
      expect(moved.view!.wires.bus.waypoints).toEqual([end('L'), a, { x: b.x, y: a.y }, b, end('R')]);
      expect(moved.view!.wires.left.tap).toEqual(a);
      expect(moved.view!.wires.right.tap).toEqual(b);
      expect(setup({ document: moved, selectedIds: [] }).dots).toEqual(expect.arrayContaining([a, b]));
      history.undo();
      expect(history.getDocument()).toEqual(doc);
    } finally {
      state.mockRestore();
    }
  });

  it.each([4, 1])('两端都是三通的直线向下拖 2 单位，与右侧水平线对齐（缩放 %s 倍）', zoom => {
    const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: ['A', 'B', 'C', 'R'].map(id => ({ id, type: 'R', value: 10 })),
      connections: [
        { id: 'bus', from: pin('A', 'n'), to: pin('R', 'p') },
        { id: 'left', from: pin('A', 'n'), to: pin('C', 'p') },
        { id: 'right', from: pin('A', 'n'), to: pin('B', 'n') },
      ],
    });
    doc.view!.viewport = { zoom, panX: 400 - 150 * zoom, panY: 300 - 100 * zoom };
    doc.view!.components = {
      A: { x: 100, y: 0, rotation: 90 }, B: { x: 200, y: 0, rotation: 90 },
      C: { x: 100, y: 200, rotation: 90 }, R: { x: 310, y: 102 },
    };
    const ports = resolveAllWorldPorts(doc);
    const end = (id: string) => ports.find(p => p.resolved.ownerId === id &&
      p.resolved.port.portId === (id === 'A' || id === 'B' ? 'n' : 'p'))!.position;
    const a = { x: 100, y: 100 }, b = { x: 200, y: 100 };
    const left = { x: 100, y: 102 }, right = { x: 200, y: 102 };
    doc.view!.wires = {
      bus: { waypoints: [end('A'), a, b, right, end('R')] },
      left: { tap: a, waypoints: [a, end('C')] }, right: { tap: b, waypoints: [b, end('B')] },
    };
    const onSelectionChange = vi.fn();
    const initial = setup({ document: doc, selectedIds: [], onSelectionChange }, { inspectWires: '1' });
    expect(initial.dots).toEqual(expect.arrayContaining([a, b]));
    // 在直线本体上拖动，避开中点手柄，覆盖小位移的真实起拖判定。
    const x = 130;
    initial.handlers.onPointerDown!(initial.pointer(x, 100, { button: 0 }));
    const selectedIds = onSelectionChange.mock.calls[0][0];
    const graphs: { edges: { id: string; path: typeof a[] }[] }[] = JSON.parse(initial.dataset.routeGraphs);
    expect(graphs.flatMap(g => g.edges).find(e => e.id === selectedIds[0])?.path).toEqual([a, b]);
    const view = setup({ document: doc, selectedIds });
    expect(view.viewport().zoom).toBe(zoom);
    view.handlers.onPointerDown!(view.pointer(x, 100, { button: 0, buttons: 1 }));
    view.handlers.onPointerMove!(view.pointer(x, 101, { buttons: 1 }));
    view.handlers.onPointerMove!(view.pointer(x, 102, { buttons: 1 }));
    expect(view.onExecuteCommand).not.toHaveBeenCalled();
    view.handlers.onPointerUp!(view.pointer(x, 102, { button: 0 }));
    expect(view.onExecuteCommand).toHaveBeenCalledTimes(1);
    const command = view.onExecuteCommand.mock.calls[0][0];
    const moved = command.apply(doc);
    expect(moved.connections).toEqual(doc.connections);
    expect(moved.view!.wires.bus.waypoints).toEqual([end('A'), left, right, end('R')]);
    expect(moved.view!.wires.left.tap).toEqual(left);
    expect(moved.view!.wires.right.tap).toEqual(right);
    expect(setup({ document: moved, selectedIds: [] }).dots).toEqual(expect.arrayContaining([left, right]));
    expect(command.revert(moved)).toEqual(doc);
  });

  async function dragCapacitorInput(targetY: number, crossing = false) {
    const pin = (instanceId: string, portId = 'p') => ({ instanceId, portId });
    const doc = ensureDocumentView({ ...createEmptyDocument('circuit'),
      components: [
        { id: 'J1', type: 'Voltage', value: 24 }, { id: 'C1', type: 'C', value: 1e-6 },
        { id: 'R1', type: 'R', value: 10 },
      ],
      connections: [
        { id: 'input', from: pin('J1'), to: pin('C1') },
        { id: 'up', from: pin('C1'), to: pin('R1', 'n') },
      ],
    });
    doc.view!.viewport = { zoom: 2, panX: -100, panY: 100 };
    doc.view!.components = {
      J1: { x: 100, y: 154 }, C1: { x: 400, y: 134 }, R1: { x: 400, y: -44, rotation: 90 },
    };
    const start = { x: 100, y: 119 }, cap = { x: 400, y: 100 }, top = { x: 400, y: 0 };
    const ports = resolveAllWorldPorts(doc);
    expect(ports.filter(p => p.side === 'top').map(p => p.position)).toEqual(expect.arrayContaining([start, cap]));
    doc.view!.wires = {
      input: { waypoints: [start, { x: start.x, y: cap.y }, cap] },
      up: { waypoints: [cap, top] },
    };
    const tap = { x: cap.x, y: 40 };
    if (crossing) {
      // 同网支路只在上方的 tap 接入，向下穿过本次平移的横线。
      doc.components!.push({ id: 'R2', type: 'R', value: 20 });
      doc.view!.components.R2 = { x: 210, y: 260, rotation: 90 };
      doc.connections!.push({ id: 'cross', from: pin('C1'), to: pin('R2') });
      const end = resolveAllWorldPorts(doc).find(p => p.resolved.ownerId === 'R2' && p.resolved.port.portId === 'p')!.position;
      doc.view!.wires.cross = { tap, waypoints: [tap, { x: end.x, y: tap.y }, end] };
    }
    const onSelectionChange = vi.fn();
    const initial = setup({ document: doc, selectedIds: [], onSelectionChange });
    expect(initial.dots).not.toContainEqual(cap);
    if (crossing) {
      expect(initial.dots).toContainEqual(tap);
      expect(initial.dots).not.toContainEqual({ x: 210, y: cap.y });
    }
    initial.handlers.onPointerDown!(initial.pointer(230, 100, { button: 0 }));
    expect(onSelectionChange).toHaveBeenCalledWith(['input']);
    const state = vi.spyOn(await import('react'), 'useState');
    try {
      const view = setup({ document: doc, selectedIds: ['input'] });
      view.handlers.onPointerDown!(view.pointer(230, 100, { button: 0, buttons: 1 }));
      view.handlers.onPointerMove!(view.pointer(230, targetY, { buttons: 1 }));
      expect(view.onExecuteCommand).not.toHaveBeenCalled();
      view.handlers.onPointerUp!(view.pointer(230, targetY, { button: 0 }));
      const hints = state.mock.results.flatMap(({ value: [initial, update] }) =>
        initial === '' && vi.isMockFunction(update) ? update.mock.calls.map(([text]) => text) : []);
      expect(hints.filter(Boolean)).toEqual([]);
      expect(view.onExecuteCommand).toHaveBeenCalledTimes(1);
      const command = view.onExecuteCommand.mock.calls[0][0];
      expect(command.category).toBe('view');
      const history = new CommandHistory(doc);
      history.pushCommand(command);
      const moved = history.getDocument();
      expect(moved.connections).toEqual(doc.connections);
      expect(moved.view!.components).toEqual(doc.view!.components);
      const saved = setup({ document: JSON.parse(JSON.stringify(moved)), selectedIds: [] });
      history.undo();
      expect(history.getDocument()).toEqual(doc);
      return { doc, moved, saved, start, cap, top, tap };
    } finally {
      state.mockRestore();
    }
  }

  it('旧布局横线直接抵达电容顶端，上拖后与原竖线共用引脚到新三通的导体', async () => {
    const { moved, saved, start, cap, top } = await dragCapacitorInput(80);
    const tee = { x: 400, y: 80 };
    expect(moved.view!.wires.input.waypoints).toEqual([start, { x: start.x, y: tee.y }, tee, cap]);
    expect(moved.view!.wires.up.waypoints).toEqual([cap, tee, top]);
    const edges = Object.values(moved.view!.routeGraphs!).flatMap(g => g.edges);
    const shared = edges.filter(e => e.path.some(p => p.x === cap.x && p.y === cap.y));
    expect(shared).toHaveLength(1);
    expect(shared[0].wireIds).toEqual(expect.arrayContaining(['input', 'up']));
    expect(saved.dots.filter(p => p.x === cap.x)).toEqual([tee]);
  });

  it.each([110, 140])('从电容顶部下拉横线到 y=%s，绕过元件本体，跨越同网支路仍不接入', async y => {
    const { doc, moved, saved, start, cap, top, tap } = await dragCapacitorInput(y, true);
    const { input, up, cross } = moved.view!.wires;
    expect(input.waypoints[0]).toEqual(start);
    expect(input.waypoints.at(-1)).toEqual(cap);
    expect(routeClear(input.waypoints, getDocumentObstacleRects(moved))).toBe(true);
    // y=110 只需绕过电容。y=140 已低于电源顶边，左右两端都必须避开实体。
    const leg = input.waypoints.slice(1).findIndex((b, i) => {
      const a = input.waypoints[i];
      return a.y === y && b.y === y && a.x < 210 && b.x > 230;
    });
    expect(leg).toBeGreaterThanOrEqual(0);
    const [body] = getDocumentObstacleRects(moved, new Set(['J1', 'R1', 'R2']));
    expect(input.waypoints[leg + 1].x).toBeLessThanOrEqual(body.x);
    expect(up.waypoints[0]).toEqual(cap);
    expect(up.waypoints.at(-1)).toEqual(top);
    expect(cross).toEqual(doc.view!.wires.cross);
    expect(saved.dots).toContainEqual(tap);
    expect(saved.dots).not.toContainEqual({ x: 210, y });
    const edges = Object.values(moved.view!.routeGraphs!).flatMap(g => g.edges);
    const nodes = (id: string) => edges.filter(e => e.wireIds?.includes(id)).flatMap(e => [e.from, e.to]);
    const inputNodes = nodes('input'), crossNodes = nodes('cross');
    expect(inputNodes.length).toBeGreaterThan(0);
    expect(crossNodes.length).toBeGreaterThan(0);
    expect(inputNodes.some(node => crossNodes.includes(node))).toBe(false);
  });
});
