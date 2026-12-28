import type { ConnectionEndpoint, InstanceDecl, LegacyControllerInterface, PortDecl, SchematicDocument } from './types.js';

const owner = (p: ConnectionEndpoint) => p.componentId ?? p.instanceId;
const signal = (p: PortDecl, direction: string, unit: string) => p.direction === direction &&
  p.kind === 'signal' && p.dtype === 'double' && p.width === 1 && p.unit === unit;

/** 仅识别旧文件声明的双向接口或已迁移的显式控制器，不依赖文件名、器件名或电路布局。 */
export function legacyControllerInterface(doc: SchematicDocument): LegacyControllerInterface | undefined {
  const workload = doc.experiment?.workload as { kind?: string; mode?: string } | undefined;
  if (doc.kind !== 'circuit' || workload?.mode !== 'pi' || doc.instances?.length !== 1 ||
      (workload.kind !== 'buck-g1' && workload.kind !== 'circuit-l1')) return;
  const { instanceId: id, fidelity } = doc.instances[0];
  if (fidelity && fidelity !== 'L1') return;
  const boundary = doc.connections?.filter(w =>
    (owner(w.from) === 'self' && owner(w.to) === id) || (owner(w.from) === id && owner(w.to) === 'self')) ?? [];
  if (!boundary.length) {
    // 仅供隐藏了根端口的编辑图使用。文件里的实际连线始终优先于缓存。
    const cached = doc.view?.controllerWiring;
    if (!cached || cached === 1) return;
    if (doc.ports?.some(p => p.portId === cached?.feedback || p.portId === cached?.command)) return;
    if (cached?.id === id && [cached.feedback, cached.command, cached.input, cached.output]
        .every(value => typeof value === 'string' && value.length > 0)) return cached;
    return;
  }
  if (boundary.length !== 2) return;
  const measurement = boundary.find(w => owner(w.from) === 'self' && owner(w.to) === id);
  const control = boundary.find(w => owner(w.from) === id && owner(w.to) === 'self');
  if (!measurement || !control) return;
  const feedback = measurement.from.portId, command = control.to.portId;
  const input = measurement.to.portId, output = control.from.portId;
  if (!input || !output || input === output ||
      !doc.ports?.some(p => p.portId === feedback && signal(p, 'output', 'V')) ||
      !doc.ports.some(p => p.portId === command && signal(p, 'input', '1'))) return;
  return { id, feedback, command, input, output };
}

export function legacyControllerId(doc: SchematicDocument): string | undefined {
  return legacyControllerInterface(doc)?.id;
}

/** 仅在旧文件没有缓存子工程端口时补充显示信息。不写回文档，不生成接线。 */
export function instancePortList(inst: InstanceDecl, doc?: SchematicDocument): PortDecl[] {
  if (inst.ports) return inst.ports;
  const cached = doc?.view?.instancePorts?.[inst.instanceId];
  if (Array.isArray(cached)) return cached;
  const binding = doc && legacyControllerInterface(doc);
  if (!doc || !binding || inst.instanceId !== binding.id) return [];
  const clockId = doc.clocks?.[0]?.clockId ?? 'sample';
  return [
    { portId: binding.input, name: '电压输入', direction: 'input', kind: 'signal', dtype: 'double', width: 1, unit: 'V', clockId },
    { portId: binding.output, name: '占空比', direction: 'output', kind: 'signal', dtype: 'double', width: 1, unit: '1', clockId },
  ];
}
