import { useMemo, useState } from 'react';
import type { DiscreteEventRecord } from '@ddea/scope';
import type { RunLoadedMetadata } from '../bridge.js';
import type { DebugOrigin } from '../cblockVectors.js';
import { eventValue } from './ControlEventDetails.js';

export interface CBlockResult {
  events: DiscreteEventRecord[];
  meta: RunLoadedMetadata;
  origin?: DebugOrigin;
}

const fields = (v: unknown): Record<string, unknown> => v && typeof v === 'object' && !Array.isArray(v)
  ? v as Record<string, unknown> : {};

export function outputComparison(data: Record<string, unknown>, origin?: DebugOrigin) {
  const record = origin?.record;
  const sample = record && JSON.stringify(data.path) === JSON.stringify(record.path) &&
    typeof data.sequence === 'number' ? record.samples[data.sequence] : undefined;
  const references = fields(data.referenceOutputs ?? (sample && sample.tick === data.tick ? sample.outputs : undefined));
  const ports = fields(data.referencePorts);
  return Object.entries(fields(data.outputs)).map(([name, actual]) => {
    const expected = Object.hasOwn(references, name) ? references[name] : undefined;
    const port = Object.hasOwn(ports, name) ? String(ports[name]) : name;
    const difference = typeof actual === 'number' && typeof expected === 'number' ? actual - expected : undefined;
    return { name, actual, port, expected, difference };
  });
}

export function CBlockComparison({ result, onLocate }: { result: CBlockResult; onLocate?: (index: number) => void }) {
  const groups = useMemo(() => {
    const output = new Map<string, { rows: number[]; first?: number }>();
    result.events.forEach((e, i) => {
      const data = e.stateChanges;
      if (e.source !== 'cblock.step' || !Array.isArray(data?.path) || typeof data.sequence !== 'number') return;
      const key = JSON.stringify(data.path);
      const group = output.get(key) ?? { rows: [] as number[], first: undefined };
      if (group.first == null && outputComparison(data, result.origin).some(v => v.difference != null && v.difference !== 0)) {
        group.first = group.rows.length;
      }
      group.rows.push(i);
      output.set(key, group);
    });
    return output;
  }, [result.events, result.origin]);
  const [path, setPath] = useState('');
  const [ordinal, setOrdinal] = useState('0');
  const key = groups.has(path) ? path : groups.keys().next().value ?? '';
  const group = groups.get(key);
  const index = group?.rows[ordinal === '' ? -1 : Number(ordinal)];
  const data = index == null ? undefined : result.events[index].stateChanges;
  const meta = result.meta;
  return <section className="cblock-comparison" data-testid="cblock-comparison" data-run-id={meta.runId}>
    <strong>隔离运行 · {result.origin?.label ?? 'C-Block 记录'}</strong>
    <p>{meta.runId} · 已验证 {meta.verifiedPrefixD} 帧 · {meta.isComplete ? '完整' : '部分记录'} · {meta.sourcePath}</p>
    {group ? <>
      <div className="toolbar-group">
        <label>实例 <select className="a3-input" value={key} data-testid="cblock-result-instance"
          onChange={e => { setPath(e.currentTarget.value); setOrdinal('0'); }}>
          {[...groups.keys()].map(id => <option key={id} value={id}>{JSON.parse(id).join('/')}</option>)}
        </select></label>
        <label>序号 <input className="a3-input" type="number" value={ordinal} min={0} max={group.rows.length - 1}
          data-testid="cblock-result-sequence" onChange={e => setOrdinal(e.currentTarget.value)} /></label>
        <span>共 {group.rows.length} 拍</span>
        {group.first != null && <button type="button" className="btn btn-xs" data-testid="cblock-first-difference"
          onClick={() => setOrdinal(String(group.first))}>首个差异 · 第 {group.first} 拍</button>}
      </div>
      {data && index != null ? <>
        <p data-testid="cblock-step-detail">第 {String(data.sequence)} 拍 · {String(data.tick)} ps · 间隔 {String(data.dtTicks)} ps ·
          {data.side === 'right' ? ' t⁺' : ' t⁻'} · {data.reset ? '复位' : '未复位'} · 调用 {String(data.callCount)} 次
          {onLocate && <button className="btn btn-xs" type="button" onClick={() => onLocate(index)}>定位事件</button>}
        </p>
        <p>实际输入 {eventValue(data.inputs)}</p>
        <table><thead><tr><th>C 端口</th><th>C 输出</th><th>内置端口</th><th>同拍参考</th><th>C − 参考</th></tr></thead>
          <tbody>{outputComparison(data, result.origin).map(r =>
            <tr key={r.name} data-testid="cblock-output" data-port={r.name}>
              <td>{r.name}</td><td>{eventValue(r.actual)}</td>
              <td>{r.expected == null ? '—' : r.port}</td><td>{eventValue(r.expected)}</td><td>{eventValue(r.difference)}</td>
            </tr>)}</tbody>
        </table>
        {data.referenceOutputs != null ? <p>当前电路由 C 输出驱动，内置结果仅作同拍比较。</p>
          : result.origin?.record ? <p>独立重放，仅与采样时刻一致的原始同名输出对照。</p> : <p>独立输入没有内置参考。</p>}
      </> : <p>已验证的记录中没有该拍。</p>}
    </> : <p>当前前缀未记录逐拍 C 调用。</p>}
  </section>;
}
