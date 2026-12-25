import { ensureDocumentView, type SchematicDocument } from '@ddea/canvas';

// G1 的单 PI 模板直接绑定这两个工程端口，并不靠显式图连线执行。
// 严格限定接口，避免给其他控制图或有自定义连线的工程猜测连接。
function isBuckPi(doc: SchematicDocument): boolean {
  const block = doc.components?.[0];
  return doc.kind === 'control' && doc.projectId === 'buck-pi' &&
    doc.components?.length === 1 && block?.type === 'PI' && !block.ports?.length &&
    !doc.instances?.length && doc.ports?.length === 2 &&
    doc.ports.every(p => p.kind === 'signal' && p.dtype === 'double' && p.width === 1) &&
    doc.ports.some(p => p.direction === 'input' && p.portId === 'vout' && p.unit === 'V') &&
    doc.ports.some(p => p.direction === 'output' && p.portId === 'duty' && p.unit === '1' &&
      p.directInputs?.length === 1 && p.directInputs[0] === 'vout');
}

export function prepareDocumentView(doc: SchematicDocument): SchematicDocument {
  const result = ensureDocumentView(doc);
  if (!isBuckPi(doc) || !result.view || Object.keys(doc.view?.components ?? {}).length ||
      Object.keys(doc.view?.ports ?? {}).length) return result;
  result.view.components[doc.components![0].id] = { x: 300, y: 160 };
  result.view.ports.vout = { x: 80, y: 160 };
  result.view.ports.duty = { x: 520, y: 160 };
  return result;
}

// 仅供画布渲染。保存、冻结、撤销及模型摘要始终读取原文档。
export function diagramFor(doc: SchematicDocument): SchematicDocument {
  if (!isBuckPi(doc) || doc.connections !== undefined) return doc;
  const instanceId = doc.components![0].id;
  return { ...doc, connections: [
    { id: 'pi:feedback', from: { instanceId: 'self', portId: 'vout' }, to: { instanceId, portId: 'in' } },
    { id: 'pi:command', from: { instanceId, portId: 'out' }, to: { instanceId: 'self', portId: 'duty' } },
  ] };
}
