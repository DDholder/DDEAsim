// PCB v1 数据契约与 crates/pcb 和 crates/runtime/src/pcb.rs 逐字段对应。
// 板坐标保留 KiCad 的方向。单位换算只发生在显示与编辑边界。
export type Point = [number, number];
export interface Layer { name: string; thicknessM: number | null; zM: number | null }
export interface Diagnostic {
  code: string; severity: string; stage: string; message: string; suggestion: string;
  object: string | null; net: string | null;
}
export interface Pad { reference: string; pin: string; center: Point; schematicPath: string | null }
export interface Copper { id: string; polygon: Point[]; layer: number; kind: string; net: string; pad: Pad | null }
export interface Hole { id: string; center: Point; layers: [number, number]; diameterM: number; net: string; plated: boolean }
export interface Board {
  version: string; sha256: string; layers: Layer[]; outline: Point[][]; thicknessM: number | null;
  copper: Copper[]; holes: Hole[]; ties: string[][]; diagnostics: Diagnostic[]; footprints: number; zones: number;
}
export interface Port { reference: string; pin: string; layer: string; id: string | null }
export interface Section { layer: string; start: Point; end: Point }
export interface Path {
  name: string; currentA: number; inlet: Port; outlet: Port; probes: [Port, Port][]; sections: Section[];
}
export interface Study {
  schemaVersion: number; boardPath: string; boardSha256: string; temperatureC: number;
  material: {
    resistivityOhmM: number; temperatureC: number; source: string;
    thicknessM: Record<string, number>; zM: Record<string, number>; platingM: number | null;
    diameterKind: string | null; viaPlatingM: Record<string, number>;
  };
  paths: Path[]; schematicPath: string | null; researchVariable: string | null;
  mesh: { edgeM: number; levels: number; maxTriangles: number; maxIterations: number; tolerance: number };
}
export interface DocumentData { board: Board; study: Study | null; name: string; boardPath: string; stale: boolean }
export interface Sample { layer: number; points: [Point, Point, Point] }
export interface Estimate {
  nodes: number; triangles: number; barrels: number; unknowns: number; estimatedBytes: number; sample: Sample[];
}
export interface Preview { inputDigest: string; diagnostics: Diagnostic[]; paths: Estimate[][] }
export interface Progress { runId: string; sequence: number; stage: string; path: number | null; level: number | null }
export interface Via {
  id: string; layers: [number, number]; resistanceOhm: number; currentA: number; lossW: number;
}
export interface Analysis {
  solution: {
    voltageDropV: number; resistanceOhm: number; copperLossW: number; layerLossesW: Record<string, number>;
    inletCurrentA: number; outletCurrentA: number; vias: Via[]; residual: number; currentError: number;
    powerError: number; portPowerW: number; iterations: number; unknowns: number;
  };
  stats: { maxEdgeM: number; minQuality: number; areaM2: number; triangles: number; nodes: number };
  probeV: number[]; sectionApm2: number[];
}
export interface PathResult {
  portIds: [string,string]; portNets: [string,string]; levels: Analysis[];
  changes: { passed: boolean; voltageChange: number; lossChange: number; diagnostics: Diagnostic[] }[];
}
export interface Run {
  runId: string; dir: string; record: {
    runId: string; study: Study; inputDigest: string; layers: Layer[]; diagnostics: Diagnostic[];
    paths: PathResult[]; converged: boolean; elapsedMs: number; peakWorkingSetBytes: number | null;
  };
}
export interface Snapshot extends Run { board: Board }
export interface Cell extends Sample {
  potentials: [number, number, number]; sources: number[];
  field: { currentDensityApm2: Point; lossDensityWpm2: number; areaM2: number };
}
export interface Chunk { cells: Cell[]; offset: number; total: number }
export interface Delta { a: number; b: number; change: number; relativeChange: number | null; resolved: boolean }
export interface Comparison {
  comparable: boolean; reasons: string[]; voltageDropV: Delta; resistanceOhm: Delta;
  copperLossW: Delta; viaCurrentsA: Record<string,Delta>;
}
export const emptyPort = (): Port => ({ reference: '', pin: '', layer: '', id: null });
export const newPath = (name: string, currentA: number): Path => ({
  name, currentA, inlet: emptyPort(), outlet: emptyPort(), probes: [], sections: [],
});
export function startStudy(doc: DocumentData): Study {
  if (doc.study) return doc.study;
  const path = newPath('供电', 1);
  if (doc.board.copper[0]?.kind === 'strip') {
    path.inlet = { reference: 'EDGE', pin: '1', layer: 'F.Cu', id: null };
    path.outlet = { ...path.inlet, pin: '2' };
  }
  return {
    schemaVersion: 1, boardPath: doc.boardPath, boardSha256: doc.board.sha256, temperatureC: 20,
    material: { resistivityOhmM: 1.72e-8, temperatureC: 20, source: '试验假设（20 ℃ 铜）',
      thicknessM: {}, zM: {}, platingM: null, diameterKind: null, viaPlatingM: {} },
    paths: [path], mesh: { edgeM: 0.001, levels: 3, maxTriangles: 500000, maxIterations: 10000, tolerance: 1e-9 },
    schematicPath: null, researchVariable: null,
  };
}
export function binding(board: Board, index: number): Port {
  const c = board.copper[index];
  if (!c.pad) throw new Error('端口必须选择焊盘');
  return { reference: c.pad.reference, pin: c.pad.pin, layer: board.layers[c.layer].name, id: c.id };
}
export function resolvePort(board: Board, port: Port) {
  const candidates: number[] = [];
  board.copper.forEach((c,i) => {
    if (c.pad && c.pad.reference === port.reference && c.pad.pin === port.pin
      && board.layers[c.layer].name === port.layer && (!port.id || port.id === c.id)) candidates.push(i);
  });
  return candidates.length === 1 ? candidates[0] : -1;
}
// 忽略独立配置的存放位置和导航信息，数值与端口映射逐项比较。
export function sameInputs(a: Study, b: Study) {
  const encode = (s: Study) => JSON.stringify({ ...s, boardPath: '', schematicPath: null, researchVariable: null },
    (_, value) => value && typeof value === 'object' && !Array.isArray(value)
      ? Object.fromEntries(Object.keys(value).sort().map(k => [k,value[k]])) : value);
  return encode(a) === encode(b);
}
export function fmt(n: number, digits = 5) {
  if (!Number.isFinite(n)) return '—';
  if (n !== 0 && (Math.abs(n) < 1e-4 || Math.abs(n) >= 1e7)) return n.toExponential(4);
  return String(Number(n.toFixed(digits)));
}
export const mm = (p: Point) => fmt(p[0]*1000,4)+'，'+fmt(p[1]*1000,4)+' mm';
export const portName = (p: Port) => p.reference ? p.reference+'.'+p.pin+' · '+p.layer : '尚未选择';
export const pathLabel = (p: Path) => portName(p.inlet)+' → '+portName(p.outlet);
export const levelName = (i: number, levels: number) => levels === 1 ? '单档' : ['粗档','中档','细档'][i];
