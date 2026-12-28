import { useMemo, useState } from 'react';
import type { SchematicDocument } from '@ddea/canvas';
import type { HostTimingConfig, HostTuningAnalyzeRequest, LoopSelection } from '../bridge.js';
import { compileControlLoop, controllerParameters, controlLoopGraph, edgeKey, initialLoopSelection } from '../controlTuning.js';

const labels: Record<string, string> = { gain: '增益', kp: 'Kp', ki: 'Ki', bias: '偏置', kd: 'Kd', filterRadS: '滤波（rad/s）', nFilter: '滤波（rad/s）' };
const delays = ['computation', 'pwmUpdate'] as const;

export function useControlLoop(doc: SchematicDocument, selectedIds: readonly string[], active?: HostTuningAnalyzeRequest) {
  const graph = useMemo(() => controlLoopGraph(doc), [doc]);
  const [selection, select] = useState<LoopSelection>(() => active?.loopSelection ?? initialLoopSelection(graph, selectedIds));
  const part = graph.controllers.find(part => part.id === selection.controllerId);
  const parameters = part && controllerParameters(part);
  const [draft, setDraft] = useState<Record<string, string>>(() => {
    const saved = active?.blocks?.find(block => block.id === part?.id)?.params;
    return saved && parameters ? Object.fromEntries(Object.keys(parameters)
      .filter(key => typeof saved[key] === 'number').map(key => [key, String(saved[key])])) : {};
  });
  const clock = doc.clocks?.find(item => item.clockId === part?.clockId) ?? (!part?.clockId && doc.clocks?.length === 1 ? doc.clocks[0] : undefined);
  const cut = graph.edges.find(edge => edge.from === selection.returnId && edge.to === selection.injectionId);
  const [delayText, setDelayText] = useState(() => delays.map(key => {
    const term = active?.timing?.[key];
    return term?.kind === 'equivalent' ? String(term.seconds) : '';
  }));
  const compiled = useMemo(() => {
    const timing: HostTimingConfig = {};
    delays.forEach((key, i) => {
      if (delayText[i].trim()) timing[key] = { kind: 'equivalent', seconds: Number(delayText[i]) };
    });
    return compileControlLoop(doc, graph, selection, {
      draft, requestId: active?.requestId ?? '', timing: Object.keys(timing).length ? timing : undefined,
    });
  }, [doc, graph, selection, draft, active?.requestId, delayText]);
  const fields = <>
    {(['plantId', 'controllerId'] as const).map(key => <label key={key} className="tuning-ctl">
      <span>{key === 'plantId' ? '被控对象' : '控制器'}</span>
      <select className="a3-input" data-testid={key === 'plantId' ? 'tuning-plant' : 'tuning-controller'} value={selection[key]}
        onChange={e => {
          select({ ...selection, [key]: e.target.value });
          if (key === 'controllerId') setDraft({});
        }}>
        <option value="">请选择</option>
        {(key === 'plantId' ? graph.plants : graph.controllers).map(part => <option key={part.id} value={part.id}>
          {part.id} · {part.type}
        </option>)}
      </select>
    </label>)}
    <label className="tuning-ctl">
      <span>断环接线 · 返回点 → 注入点</span>
      <select className="a3-input" value={cut ? edgeKey(cut) : ''} data-testid="tuning-cut" onChange={e => {
        const edge = graph.edges.find(edge => edgeKey(edge) === e.target.value);
        select({ ...selection, returnId: edge?.from ?? '', injectionId: edge?.to ?? '' });
      }}>
        <option value="">请选择一条实际接线</option>
        {graph.edges.map((edge, i) => <option key={i} value={edgeKey(edge)} data-from={edge.from} data-to={edge.to}>
          {edge.from}.{edge.fromPort} → {edge.to}.{edge.toPort}（× {edge.gain}）
        </option>)}
      </select>
    </label>
    {part && clock && <div className="tuning-ctl" data-testid="tuning-clock">
      <span>时钟 {clock.clockId} · {part.realization === 'c3' ? 'C3' : '逐拍控制器'}</span>
      <span>周期 {clock.period} s · 相位 {clock.phase ?? 0} s</span>
    </div>}
    {parameters && !!Object.keys(parameters).length && <div className="tuning-draft" data-testid="tuning-draft">
      {Object.entries(parameters).map(([key, value]) => <label key={key} className="tuning-ctl">
        <span>{labels[key]}</span>
        <input className="a3-input a3-input-sm" data-testid={`tuning-${key}`} value={draft[key] ?? String(value)}
          onChange={e => setDraft({ ...draft, [key]: e.target.value })} />
      </label>)}
      <button type="button" className="btn" onClick={() => setDraft({})} data-testid="tuning-reset">还原为画布参数</button>
    </div>}
    <details className="tuning-ctl">
      <summary>等效延迟（仅分析）</summary>
      <div className="tuning-draft">
        {delays.map((key, i) => <label key={key} className="tuning-ctl">
          <span>{key === 'computation' ? '计算' : 'PWM 更新'}（s）</span>
          <input className="a3-input" data-testid={`tuning-delay-${key}`} value={delayText[i]} placeholder="不额外计入"
            onChange={e => setDelayText(delayText.map((v, j) => i === j ? e.target.value : v))} />
        </label>)}
      </div>
      <span>已由图中延迟块或 L1 计入的延迟请留空。应用仅更新控制器参数。</span>
    </details>
  </>;
  return { compiled, fields };
}
