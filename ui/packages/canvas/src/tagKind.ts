/** 标签只参与图编辑。执行层接收解析后的端口、信号连接和物理节点。 */
export const signalTagTypes = ['Goto', 'From', 'SignalInput', 'SignalOutput'] as const;
export type SignalTagType = typeof signalTagTypes[number];
export type NetworkTagType = SignalTagType | 'NetLabel' | 'NetPort';

export function isSignalTag(type?: string): type is SignalTagType {
  return signalTagTypes.some(value => value === type);
}

export function isNetworkTag(type?: string): type is NetworkTagType {
  return isSignalTag(type) || type === 'NetLabel' || type === 'NetPort';
}

export function isBoundaryTag(type: string) {
  return type === 'NetPort' || type === 'SignalInput' || type === 'SignalOutput';
}
