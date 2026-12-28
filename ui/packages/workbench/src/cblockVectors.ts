import type { CBlockSpec } from '@ddea/canvas';
import type { DiscreteEventRecord } from '@ddea/scope';
import type { CBlockField, CBlockValue, CBlockVectorInstance, CBlockVectors, RunLoadedMetadata } from './bridge.js';

type ObjectMap = Record<string, unknown>;
type Mapping = Record<string, string | string[]>;
type PortValues = Record<string, CBlockValue>;

export interface ControlSample {
  tick: number;
  inputs: PortValues;
  outputs: PortValues;
}

export interface ControlRecord {
  runId: string;
  sourcePath: string;
  groups: { path: string[]; samples: ControlSample[] }[];
}

export interface DebugOrigin {
  label: string;
  record?: { runId: string; path: string[]; samples: ControlSample[] };
}

export const vectorFormat = 'ddea.cblock-input/1';
const object = (v: unknown): v is ObjectMap => !!v && typeof v === 'object' && !Array.isArray(v);
const name = (v: unknown): v is string => typeof v === 'string' && !!v.trim();
const segments = (v: unknown): v is string[] => Array.isArray(v) && !!v.length && v.length <= 32 &&
  v.every(s => name(s) && !s.includes('\0') && new TextEncoder().encode(s).length <= 128);
const safe = (v: unknown): v is number => typeof v === 'number' && Number.isSafeInteger(v) && v >= 0;
const pathKey = (path: unknown) => JSON.stringify(path);

function keys(item: ObjectMap, fields: string[], label: string) {
  const extra = Object.keys(item).find(key => !fields.includes(key));
  if (extra != null) throw new Error(`${label}含未声明的字段 ${extra}。`);
}

function width(field: CBlockField) {
  const n = field.width ?? 1;
  if (!Number.isSafeInteger(n) || n < 1 || n > 65536) throw new Error(`端口 ${field.id} 宽度无效。`);
  return n;
}

function scalar(dtype: CBlockField['dtype'], value: unknown) {
  if (dtype === 'bool') return value === true || value === false || value === 0 || value === 1;
  if (typeof value !== 'number' || !Number.isFinite(value)) return false;
  if (dtype === 'double') return true;
  if (dtype === 'float') return Math.abs(value) <= 3.4028234663852886e38;
  if (dtype === 'int32_t') return Number.isInteger(value) && value >= -2147483648 && value <= 2147483647;
  return dtype === 'uint8_t' && Number.isInteger(value) && value >= 0 && value < 256;
}

function validateFields(fields: CBlockField[] = [], values: unknown, label: string, binding = false) {
  if (!object(values)) throw new Error(`请提供${label}对象。`);
  keys(values, fields.map(f => f.id), label);
  for (const f of fields) {
    const n = width(f);
    const value = values[f.id];
    const check = (v: unknown) => binding ? name(v) : scalar(f.dtype, v);
    if (!Object.hasOwn(values, f.id) || (n === 1 ? !check(value) :
      !Array.isArray(value) || value.length !== n || !value.every(check))) {
      throw new Error(`${label}的 ${f.id} 须提供 ${binding ? '绑定名称' : f.dtype}${n > 1 ? `[${n}]` : ''}。`);
    }
  }
}

/** 输入完整、实例独立、时刻保真。版本不匹配时绝不退回样本路径。 */
export function validateVectors(value: unknown, spec: CBlockSpec): CBlockVectors {
  if (!object(value) || value.format !== vectorFormat) throw new Error(`仅支持 ${vectorFormat} 格式。`);
  keys(value, ['format', 'instances', 'rows', 'circuit'], '向量');
  if (!Array.isArray(value.instances) || !value.instances.length || value.instances.length > 64) throw new Error('需要 1 至 64 个控制实例。');
  if (value.instances.length > 1 && spec.reentrant !== true) throw new Error('组件未声明可重入，不能同时调试多个实例。');
  const joint = Object.hasOwn(value, 'circuit');
  if (joint === Object.hasOwn(value, 'rows')) throw new Error('请在逐拍输入与电路联算之间选择一种。');
  const sequences = new Map<string, { next: number; tick: number; first: number; side: string }>();
  for (const entry of value.instances) {
    if (!object(entry) || !segments(entry.path)) throw new Error('请用非空字符串数组填写实例路径。');
    keys(entry, ['path', 'trigger', 'side', 'periodTicks', 'params', ...(joint ? ['bindings'] : [])], '实例');
    const key = pathKey(entry.path);
    if (sequences.has(key)) throw new Error(`实例 ${key} 重复。`);
    if (entry.side !== 'left' && entry.side !== 'right') throw new Error(`实例 ${key} 须选择输入侧。`);
    if (entry.trigger === 'periodic') {
      if (!safe(entry.periodTicks) || entry.periodTicks <= 0) throw new Error('周期实例须填写正整数皮秒间隔。');
    } else if (entry.trigger !== 'edge' || ('periodTicks' in entry && !safe(entry.periodTicks))) {
      throw new Error('实例触发方式须为周期或边沿，间隔为非负整数皮秒。');
    }
    sequences.set(key, { next: 0, tick: -1, side: entry.side, first: entry.trigger === 'periodic' ? Number(entry.periodTicks) : 0 });
    validateFields(spec.params, Object.hasOwn(entry, 'params') ? entry.params : {}, `实例 ${key} 参数`);
    if (joint) {
      if (!object(entry.bindings) || !object(entry.bindings.outputs)) throw new Error('电路联算须绑定输入和输出。');
      keys(entry.bindings, ['inputs', 'outputs'], '端口绑定');
      validateFields(spec.inputs, entry.bindings.inputs, `实例 ${key} 输入`, true);
      const outputs = Object.entries(entry.bindings.outputs);
      if (!outputs.length || outputs.some(([id, port]) =>
          !spec.outputs?.some(f => f.id === id && width(f) === 1) || !name(port)) ||
          new Set(outputs.map(([, port]) => port)).size !== outputs.length) {
        throw new Error('请将 C 标量输出分别绑定到模板的占空比和已接线的使能输出。');
      }
    }
  }
  if (joint) {
    const source = value.circuit;
    if (!object(source) || !name(source.relativePath) || source.relativePath.includes(':') ||
        source.relativePath.split(/[\\/]/).some(part => !part || part === '.' || part === '..')) {
      throw new Error('请填写当前工程目录内的电路相对路径。');
    }
    keys(source, ['relativePath'], '电路');
  } else {
    if (!Array.isArray(value.rows) || !value.rows.length || value.rows.length > 100000) throw new Error('请提供 1 至 100,000 行逐拍输入。');
    value.rows.forEach((row, i) => {
      const label = `第 ${i + 1} 行`;
      if (!object(row) || !segments(row.path)) throw new Error(`${label}缺少实例路径。`);
      keys(row, ['path', 'tick', 'sequence', 'inputs', 'reset', 'dtTicks', 'side'], label);
      const local = sequences.get(pathKey(row.path));
      if (!local || row.sequence !== local.next || !safe(row.tick) || row.tick <= local.tick) {
        throw new Error(`${label}实例、序号或时刻无效。实例序号从 0 连续递增，时刻以整数皮秒填写。`);
      }
      if (('side' in row && row.side !== local.side) ||
          ('dtTicks' in row && row.dtTicks !== (local.next === 0 ? local.first : row.tick - local.tick))) {
        throw new Error(`${label}采样侧或间隔与声明和实际触发不符。`);
      }
      if ('reset' in row && typeof row.reset !== 'boolean') throw new Error(`${label}复位标记须为布尔值。`);
      validateFields(spec.inputs, row.inputs, label);
      local.tick = row.tick;
      local.next++;
    });
    if ([...sequences.values()].some(s => !s.next)) throw new Error('有实例缺少输入行。');
  }
  return value as unknown as CBlockVectors;
}

/** 仅读取完整的内置控制记录。波形包络和图上的最新元件参数不能代替采样值。 */
export function captureControlRecord(events: DiscreteEventRecord[], meta: RunLoadedMetadata): ControlRecord | undefined {
  if (meta.engine !== 'circuit-l1/1' || !meta.runId || !meta.isComplete || meta.hasGap || meta.hasPartialTail) return;
  const groups = new Map<string, ControlRecord['groups'][number]>();
  for (const event of events) {
    if (event.source !== 'control.sample') continue;
    const { path, tick, inputs, outputs } = event.stateChanges ?? {};
    if (!segments(path) || !safe(tick) || !object(inputs) || !object(outputs)) return;
    const key = pathKey(path);
    let group = groups.get(key);
    if (!group) { group = { path, samples: [] }; groups.set(key, group); }
    if ((group.samples.at(-1)?.tick ?? -1) >= tick) return;
    group.samples.push({ tick, inputs: inputs as PortValues, outputs: outputs as PortValues });
  }
  if (groups.size) return { runId: meta.runId, sourcePath: meta.sourcePath, groups: [...groups.values()] };
}

export function recordVectors(group: ControlRecord['groups'][number], spec: CBlockSpec,
    options: Omit<CBlockVectorInstance, 'path' | 'bindings'>, mapping: Mapping): CBlockVectors {
  validateFields(spec.inputs, mapping, '采样映射', true);
  const rows = group.samples.map(({ tick, inputs }, sequence) => {
    const read = (key: string) => {
      if (!Object.hasOwn(inputs, key)) throw new Error(`第 ${sequence} 拍缺少输入 ${key}，已阻止运行。`);
      return inputs[key];
    };
    const values = Object.fromEntries(Object.entries(mapping).map(([id, source]) =>
      [id, Array.isArray(source) ? source.map(read) : read(source)]));
    return { path: group.path, tick, sequence, inputs: values, reset: false };
  });
  return validateVectors({ format: vectorFormat, instances: [{ path: group.path, ...options }], rows }, spec);
}

export function fieldTemplate(fields: CBlockField[] = [], binding = false) {
  return Object.fromEntries(fields.map(f => {
    const placeholder = binding ? f.id : f.dtype === 'bool' ? false : 0;
    const count = f.width ?? 1;
    return [f.id, count === 1 ? placeholder : count > 0 && count <= 1024 ? Array(count).fill(placeholder) : []];
  }));
}

export function vectorTemplate(spec: CBlockSpec, id: string, circuit: boolean) {
  const path = [id];
  const instance = { path, trigger: 'periodic', periodTicks: 10000000, side: 'left', params: fieldTemplate(spec.params) };
  const bindings = { inputs: fieldTemplate(spec.inputs, true),
    outputs: fieldTemplate(spec.outputs?.filter(f => (f.width ?? 1) === 1), true) };
  const options = circuit ? { instances: [{ ...instance, bindings }], circuit: { relativePath: '' } }
    : { instances: [instance], rows: [{ path, tick: 0, sequence: 0, inputs: fieldTemplate(spec.inputs), reset: false }] };
  return JSON.stringify({ format: vectorFormat, ...options }, null, 2);
}
