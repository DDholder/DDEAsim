import type { CBlockSpec, ComponentDecl } from '@ddea/canvas';
import type { CBlockVectors, CBlockVectorInstance } from '../bridge.js';
import {
  fieldTemplate, recordVectors, validateVectors, vectorTemplate, type ControlRecord, type DebugOrigin,
} from '../cblockVectors.js';

type Mode = 'samples' | 'rows' | 'record' | 'circuit';
export interface InputDraft { mode: Mode; text: string; group?: number; runId?: string }
export interface DebugInput { samples?: number[]; vectors?: CBlockVectors; origin: DebugOrigin }
type Prepared = { value: DebugInput; error?: never } | { error: string; value?: never };

export const legacyInput: InputDraft = { mode: 'samples', text: '' };

function readJson(text: string) {
  try { return JSON.parse(text); }
  catch { throw new Error('请输入有效的 JSON，检查双引号、逗号和数值。'); }
}

export function recordDraft(component: ComponentDecl, record: ControlRecord, group: number): InputDraft {
  const { samples } = record.groups[group];
  const spec = component.cblock ?? { blockName: component.id };
  const inputs = fieldTemplate(spec.inputs, true);
  for (const [id, v] of Object.entries(inputs)) {
    if (Array.isArray(v)) inputs[id] = v.map(() => '');
    else if (!Object.hasOwn(samples[0].inputs, id)) inputs[id] = '';
  }
  const params: Record<string, unknown> = fieldTemplate(spec.params);
  for (const key of Object.keys(params)) if (component[key] != null) params[key] = component[key];
  const interval = samples.length > 1 ? samples[1].tick - samples[0].tick : undefined;
  const text = JSON.stringify({ trigger: interval ? 'periodic' : 'edge', periodTicks: interval, side: 'left', params, inputs }, null, 2);
  return { mode: 'record', text, group, runId: record.runId };
}

export function prepareDebugInput(draft: InputDraft, spec?: CBlockSpec, record?: ControlRecord): Prepared {
  try {
    if (draft.mode === 'samples') {
      const samples = draft.text.trim() ? draft.text.trim().split(/[\s,，]+/).map(Number) : undefined;
      if (samples?.some(v => !Number.isFinite(v))) throw new Error('旧样本仅接受有限数值。');
      return { value: { ...(samples && { samples }), origin: { label: '旧单输入样本' } } };
    }
    if (!spec) throw new Error('请先确认端口声明、保存工程，再授权调试。');
    if (draft.mode === 'record') {
      const group = record?.groups[draft.group ?? -1];
      if (!record || draft.runId !== record.runId || !group) throw new Error('请先载入完整的联合记录，再明确选择控制实例。');
      const config = readJson(draft.text);
      if (!config || typeof config !== 'object' || Object.keys(config).some(key =>
        !['trigger', 'periodTicks', 'side', 'params', 'inputs'].includes(key))) throw new Error('导入记录时只能指定触发、输入侧、参数和端口映射。');
      const { inputs, ...options } = config;
      const vectors = recordVectors(group, spec, options as CBlockVectorInstance, inputs);
      return { value: { vectors, origin: {
        label: `记录 ${record.runId} · ${group.path.join('/')} · ${group.samples.length} 拍`,
        record: { runId: record.runId, ...group },
      } } };
    }
    const vectors = validateVectors(readJson(draft.text), spec);
    if ((draft.mode === 'circuit') !== !!vectors.circuit) throw new Error('输入内容与所选来源不同，请切换到对应的调试方式。');
    const label = vectors.circuit ? `电路联算 · ${vectors.circuit.relativePath}` : `逐端口输入 · ${vectors.rows.length} 行`;
    return { value: { vectors, origin: { label } } };
  } catch (e) {
    return { error: e instanceof Error ? e.message : '请检查端口和样本。' };
  }
}

function RecordMapping({ record, draft, component, update }: {
  record?: ControlRecord; draft: InputDraft; component: ComponentDecl; update: (d: InputDraft) => void;
}) {
  if (!record) return <p>请先用「打开运行记录」载入完整的 L1 联合记录。也可先运行电路，再打开 C-Block 工程。</p>;
  const group = draft.runId === record.runId ? record.groups[draft.group ?? -1] : undefined;
  const ports = Object.keys(group?.samples[0]?.inputs ?? {});
  let config;
  try { config = JSON.parse(draft.text); } catch { /* 输入过程保留原文本 */ }
  return <>
    <p data-testid="cblock-record-source">来源 {record.runId} · {record.sourcePath}</p>
    <label>控制实例<select className="a3-input" data-testid="cblock-record-instance" value={group ? draft.group : ''}
      onChange={e => update(e.target.value === '' ? { mode: 'record', text: '' } : recordDraft(component, record, Number(e.target.value)))}>
      <option value="">请选择实例</option>
      {record.groups.map((g, i) => <option key={i} value={i}>{g.path.join('/')} · {g.samples.length} 拍</option>)}
    </select></label>
    {group && <p>原始采样 {group.samples[0].tick} 至 {group.samples.at(-1)?.tick} ps。请核实首拍名义周期、采样侧及参数。
      后续间隔由记录决定。接到布尔故障输入的样本不会额外复位整个模块。</p>}
    {group && config?.inputs && typeof config.inputs === 'object' && <div className="a4-form-grid">
      {component.cblock?.inputs?.flatMap(f => {
        const names = config.inputs[f.id];
        const array = Array.isArray(names);
        return (array ? names : [names]).map((v: string, i: number) =>
          <label key={`${f.id}/${i}`}>{f.id}{array ? `[${i}]` : ''} · {f.dtype}
            <select className="a3-input" data-testid={`cblock-map-${f.id}-${i}`} value={typeof v === 'string' ? v : ''}
              onChange={e => {
                const next = array ? names.map((x: string, j: number) => i === j ? e.target.value : x) : e.target.value;
                update({ ...draft, text: JSON.stringify({ ...config, inputs: { ...config.inputs, [f.id]: next } }, null, 2) });
              }}>
              <option value="">请选择采样端口</option>
              {ports.map(port => <option key={port} value={port}>{port}</option>)}
            </select>
          </label>);
      })}
    </div>}
  </>;
}

export function CBlockInputs({ draft, update, component, record, locked, prepared }: {
  draft: InputDraft;
  update: (d: InputDraft) => void;
  component: ComponentDecl;
  record?: ControlRecord;
  locked: boolean;
  prepared: Prepared;
}) {
  const spec = component.cblock ?? { blockName: component.id };
  const vector = draft.mode !== 'samples';
  const select = (mode: Mode) => update({ mode,
    text: mode === 'rows' || mode === 'circuit' ? vectorTemplate(spec, component.id, mode === 'circuit') : '' });
  return <section className="cblock-inputs" data-testid="cblock-inputs">
    <label>调试输入<select className="a3-input" value={draft.mode} data-testid="cblock-input-mode"
      onChange={e => select(e.target.value as Mode)}>
      <option value="samples">旧单输入样本</option>
      <option value="rows">逐端口输入 · 独立调试</option>
      <option value="record">导入已加载的控制记录</option>
      <option value="circuit">电路联算 · 使用 C 输出驱动</option>
    </select></label>
    <fieldset disabled={locked} data-testid="cblock-input-fields">
      {!vector && <label>样本序列（留空使用旧默认序列）
        <input className="a3-input" data-testid="cblock-samples" value={draft.text} placeholder="例如 0, 0.5, 1"
          onChange={e => update({ ...draft, text: e.target.value })} />
      </label>}
      {draft.mode === 'record' && <RecordMapping {...{ component, record, update, draft }} />}
      {(draft.mode === 'rows' || draft.mode === 'circuit') && <>
        <p>初始文本为示意值，请按实际参数、输入和绑定填写。时刻与间隔均为整数皮秒，实例序号从 0 开始。</p>
        {draft.mode === 'circuit' && <p>填写工程内电路相对路径、实例路径与实际模板端口。只绑定控制命令和已接线的使能，其他输出可留作观测。</p>}
        <label>载入向量文件<input type="file" accept=".json,application/json" data-testid="cblock-vector-file"
          onChange={async event => {
            const file = event.target.files?.[0];
            if (!file) return;
            try { update({ mode: draft.mode, text: await file.text() }); }
            catch { update({ mode: draft.mode, text: '' }); }
          }} /></label>
      </>}
      {vector && (draft.mode !== 'record' || draft.group != null) && <label>
        {draft.mode === 'record' ? '触发、参数与输入映射' : '实例及向量（JSON）'}
        <textarea rows={9} className="a3-input" spellCheck={false} value={draft.text} data-testid="cblock-vectors-input"
          onChange={e => update({ ...draft, text: e.target.value })} />
      </label>}
    </fieldset>
    {prepared.error ? <div role="alert" className="sev-error" data-testid="cblock-vector-error">{prepared.error}</div>
      : vector && prepared.value && <div data-testid="cblock-vector-summary">{prepared.value.origin.label} · {prepared.value.vectors?.instances.length} 个实例</div>}
  </section>;
}
