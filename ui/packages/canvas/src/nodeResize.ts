import { getNodeBoundingRect } from './geometry.js';
import { getComponentSize, getInstanceSize, getProjectPortSize } from './library.js';
import { resolveNodePlacement } from './model.js';
import type { NodePlacement, Point, SchematicDocument } from './types.js';

/** 只为单选节点提供四角手柄，避免与多选移动及线段手柄冲突。 */
export function resizeHandles(doc: SchematicDocument, selection: readonly string[]) {
  if (selection.length !== 1) return [];
  const key = selection[0];
  const component = doc.components?.find(c => c.id === key);
  const instance = doc.instances?.find(i => i.instanceId === key);
  const port = doc.ports.find(p => `port:${p.portId}` === key);
  const node = component ? { kind: 'component' as const, id: key, size: getComponentSize(component) }
    : instance ? { kind: 'instance' as const, id: key, size: getInstanceSize(instance) }
    : port ? { kind: 'port' as const, id: port.portId, size: getProjectPortSize() } : undefined;
  if (!node) return [];
  const placement = resolveNodePlacement(doc, node.kind, node.id);
  const rect = getNodeBoundingRect(placement, node.size);
  return [-1, 1].flatMap(dx => [-1, 1].map(dy => ({
    ...node, placement, rect, dx, dy,
    x: placement.x + dx * rect.width / 2,
    y: placement.y + dy * rect.height / 2,
    cursor: dx === dy ? 'nwse-resize' : 'nesw-resize',
  })));
}

export type ResizeHandle = ReturnType<typeof resizeHandles>[number];

/** 位移以按下位置为准，固定对角。旋转后画布上的宽高与局部宽高可能互换。 */
export function resizePlacement(handle: ResizeHandle, delta: Point, proportional: boolean): NodePlacement {
  const { placement, size, rect, dx, dy } = handle;
  const swapped = (placement.rotation ?? 0) % 180 !== 0;
  const minWidth = Math.max(32, size.width * 0.4);
  const minHeight = Math.max(24, size.height * 0.4);
  const minX = swapped ? minHeight : minWidth, minY = swapped ? minWidth : minHeight;
  let w = rect.width + dx * Math.round(delta.x);
  let h = rect.height + dy * Math.round(delta.y);
  if (proportional) {
    const ratio = (w * rect.width + h * rect.height) / (rect.width ** 2 + rect.height ** 2);
    const scale = Math.max(ratio, minX / rect.width, minY / rect.height);
    w = rect.width * scale;
    h = rect.height * scale;
  } else {
    w = Math.max(minX, w);
    h = Math.max(minY, h);
  }
  if (w === rect.width && h === rect.height) return placement;
  return {
    ...placement,
    x: placement.x + dx * (w - rect.width) / 2,
    y: placement.y + dy * (h - rect.height) / 2,
    width: swapped ? h : w,
    height: swapped ? w : h,
  };
}
