import type { ComponentDecl, PortClassification, PortDecl, ProjectKind } from './types.js';

export function isPwmTerminal(type: string | undefined, portId: string): boolean {
  return type === 'PWM' && (portId === 'out' || portId === 'ref');
}

export function isPowerSwitch(type: string | undefined): boolean {
  return type === 'Switch' || type === 'IGBT' || type === 'MOSFET' || type === 'Mosfet';
}

export function classifyPort(type: string | undefined, port: Pick<PortDecl, 'portId' | 'kind'>): PortClassification {
  if (port.kind === 'physical') return { domain: 'electrical', role: 'terminal' };
  if (type === 'Scope') return { domain: 'numeric', role: 'measurement' };
  // 旧版 PWM.gate 是触发事件，继续遵守原有的触发端口协议。
  return { domain: 'numeric', role: port.kind };
}

export function controlClock(part: ComponentDecl | undefined, port: PortDecl): string {
  const override = port.direction === 'input' ? part?.inputClockId : port.direction === 'output' ? part?.outputClockId : undefined;
  return typeof override === 'string' && override ? override : port.clockId;
}

/** 只读示波器另行解析，物理电压转数值必须使用测量端口。 */
export function portMismatch(kind: ProjectKind, a: PortClassification, b: PortClassification): string | undefined {
  if (a.role === 'measurement' || b.role === 'measurement') return '示波器通道只能测量，不能驱动其它端口。';
  if (a.role === 'terminal' || b.role === 'terminal') {
    if (kind === 'control' || a.role !== b.role) return '电气端子不能直连数值端口，请使用受控源或测量探针。';
  } else if (a.role !== b.role) return '触发事件只能连接触发端口，不能直接连接数值信号。';
}

// 工程输入对本地元件是输出；在电路与子工程组合时，使用工程对外声明的方向。
export function wiringDirection(kind: ProjectKind, port: PortDecl, self: boolean, peerIsInstance: boolean) {
  if (!self || (kind === 'circuit' && peerIsInstance) || port.direction === 'inout') return port.direction;
  return port.direction === 'input' ? 'output' : 'input';
}
