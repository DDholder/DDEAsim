import { useEffect, useMemo, useState, type RefObject } from 'react';
import { computeModelDigest, type SchematicDocument, type SchematicValidationResult } from '@ddea/canvas';
import type { CircuitCompileReport, CircuitModelAudit, DiagnosticItem, WorkbenchBridge } from './bridge.js';
import { isCircuitL1 } from './circuitExperiment.js';
import { componentLabel } from './componentCatalog.js';

export function circuitReviewIssue(report: CircuitCompileReport, revision: number, signals: readonly string[]) {
  if (report.frozenRevision !== revision) return '电路预检修订不匹配，请重新检查。';
  const error = report.diagnostics.find(d => d.severity === 'error' || d.severity === 'fatal');
  if (error) return error.message;
  if (!report.ok || !report.planDigest) return report.diagnostics[0]?.message ?? '电路预检未通过。';
  const missing = signals.find(id => !id.endsWith('.out') && !report.channels?.some(c => c.id === id));
  if (missing) return `示波器请求了不可用的记录通道 ${missing}，请检查测点和驱动。`;
}

/** 仅重新布局时保持当前计划。切换工程、修订、目标或重新检查会使旧回执立即失效。 */
export function useCircuitReview(bridge: RefObject<WorkbenchBridge | null>, enabled: boolean, doc: SchematicDocument,
    revision: number, path: string | null, signals: readonly string[]) {
  const [generation, bump] = useState(0);
  const [paused, pause] = useState<object>();
  const digest = useMemo(() => enabled ? computeModelDigest(doc) : undefined, [enabled, doc]);
  const ticket = useMemo(() => ({ revision, digest, path, generation }), [revision, digest, path, generation]);
  const [latest, receive] = useState<{ ticket: object; report?: CircuitCompileReport; error?: string }>();
  const cancelled = paused === ticket;
  useEffect(() => {
    if (!enabled || cancelled) return;
    let live = true;
    const timer = setTimeout(async () => {
      try {
        if (!bridge.current) throw new Error('尚未连接桌面宿主。');
        const report = await bridge.current.compileCircuit({ frozenRevision: revision,
          frozenDocument: structuredClone(doc), sourcePath: path });
        if (live) receive({ ticket, report });
      } catch (e) {
        if (live) receive({ ticket, error: e instanceof Error ? e.message : '无法完成电路预检。' });
      }
    }, 180);
    return () => { live = false; clearTimeout(timer); bridge.current?.cancelCircuitCompile(); };
  }, [ticket, bridge, enabled, cancelled]);
  const result = enabled && !cancelled && latest?.ticket === ticket ? latest : undefined;
  const pending = enabled && !cancelled && !result;
  const reason = pending ? `正在检查第 ${revision} 版电路` : cancelled ? '已取消电路预检。'
    : result?.report ? circuitReviewIssue(result.report, revision, signals) : result?.error;
  return { reason, pending, cancelled, report: result?.report,
    retry: () => bump(v => v + 1), cancel: () => pause(ticket) };
}

export function runDiagnostic(doc: SchematicDocument, reason: string): DiagnosticItem {
  const parts = doc.components ?? [];
  const componentId = parts.filter(c => reason.includes(c.id)).sort((a, b) => b.id.length - a.id.length)[0]?.id;
  const index = parts.findIndex(c => c.id === componentId);
  const part = parts[index];
  const adjacent = part && parts.filter(other => other !== part &&
    [other.p, other.n].some(pin => !!pin && pin !== '0' && (pin === part.p || pin === part.n)));
  return {
    severity: 'error', code: 'workbench.preflight',
    message: reason, componentId, components: adjacent ? adjacent.map(c => c.id) : undefined,
    pointer: (doc.view?.openNets?.length ? '/view/openNets/0' : index >= 0 ? `/components/${index}` : undefined),
  };
}

export function diagnosticTargets(doc: SchematicDocument, diagnostic: DiagnosticItem) {
  const found = /^\/components\/(\d+)(?:\/|$)/.exec(diagnostic.pointer ?? '');
  const id = diagnostic.componentId ?? (found && doc.components?.[Number(found[1])]?.id);
  const related = Array.isArray(diagnostic.components) ? diagnostic.components : [];
  return (doc.components ?? []).filter(c => c.id === id || related.includes(c.id)).map(c => c.id)
    .sort((a, b) => Number(b === id) - Number(a === id));
}

export function circuitDiagnostics(doc: SchematicDocument, validation: SchematicValidationResult, project: DiagnosticItem[],
    job: DiagnosticItem[], reason?: string, report?: CircuitCompileReport) {
  const rows: DiagnosticItem[] = [
    ...(report?.diagnostics ?? []), ...project,
    ...validation.diagnostics.map(d => ({ severity: d.severity, code: d.code, pointer: d.pointer,
      componentId: d.componentIds?.[0], components: d.componentIds, message: d.message, suggestion: d.suggestion })),
    ...job,
  ];
  if (reason && !rows.some(r => r.message === reason || `[${r.code}] ${r.message}` === reason)) rows.unshift(runDiagnostic(doc, reason));
  const seen = new Set<string>();
  return rows.filter(row => {
    const key = JSON.stringify([row.code, row.pointer, row.instancePath, row.componentId, row.message]);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

const auditPageSize = 20;

export function matchingDevices(audit: CircuitModelAudit, query: string) {
  const term = query.trim().toLowerCase();
  if (!term) return audit.devices;
  const matches = (s: string) => s.toLowerCase().includes(term);
  return audit.devices.filter(d => matches(d.id) || matches(d.type) || matches(componentLabel(d.type))
    || d.parameters.some(p => matches(p.name) || matches(p.source)) || d.limitations.some(matches));
}

function ModelAudit({ doc, audit, onFocus }: {
  doc: SchematicDocument; audit: CircuitModelAudit; onFocus: (ids: string[]) => void;
}) {
  const [query, setQuery] = useState('');
  const [limit, setLimit] = useState(auditPageSize);
  const rows = matchingDevices(audit, query);
  const targets = new Set(doc.components?.map(c => c.id));
  const instances = new Set(doc.instances?.map(i => i.instanceId));
  return <details className="model-audit" data-testid="model-audit">
    <summary>模型生效参数与限制（{audit.devices.length} 个元件）</summary>
    <div className="model-audit-notes">本次 L1 编译采用的参数，实物精度需另行验证。
      {audit.limitations.map((note, i) => <div key={i}>{note}</div>)}
    </div>
    {audit.devices.length > 0 && <input type="search" data-testid="model-audit-filter" value={query}
      aria-label="筛选模型生效清单" placeholder="搜索元件、参数、来源或限制"
      onChange={e => { setQuery(e.target.value); setLimit(auditPageSize); }} />}
    {rows.slice(0, limit).map(d => {
      const instance = d.id.split('/')[0];
      const target = targets.has(d.id) ? d.id : d.id.includes('/') && instances.has(instance) ? instance : undefined;
      return <details key={d.id} className="model-audit-row" data-testid="model-audit-row" data-component-id={d.id}>
        <summary>{d.id} · {componentLabel(d.type)}
          {d.limitations.length > 0 && <span> · {d.limitations.length} 项限制</span>}
        </summary>
        {d.parameters.map((p, i) => <div key={i} className="model-audit-parameter">
          <div>{p.name} <strong>{p.value}{p.unit && ' ' + p.unit}</strong></div>
          <div className="model-audit-source">来源 · {p.source}</div>
        </div>)}
        {d.limitations.map((note, i) => <div key={i} className="model-audit-notes">{note}</div>)}
        {target && <button type="button" className="btn btn-xs" data-testid="model-audit-locate"
          data-component-id={target} onClick={() => onFocus([target])}>
          {target === d.id ? '定位元件' : '定位实例'} {target}
        </button>}
      </details>;
    })}
    {rows.length === 0 && audit.devices.length > 0 && <div>没有匹配的元件。</div>}
    {rows.length > limit && <button type="button" className="btn" data-testid="model-audit-more"
      onClick={() => setLimit(n => n + auditPageSize)}>继续显示（已显示 {limit} / {rows.length}）</button>}
  </details>;
}

export function CircuitReview({ doc, validation, report, onFocus }: {
  doc: SchematicDocument; validation: SchematicValidationResult; report?: CircuitCompileReport;
  onFocus: (ids: string[], node?: string) => void;
}) {
  if (!isCircuitL1(doc)) return null;
  const nets = validation.circuit?.nets ?? [];
  return <section className="circuit-review" data-testid="circuit-review">
    {report?.ok && <><strong>电路仿真 · 修订 {report.frozenRevision} · {report.samples} 个采样点</strong>
      <div>计划摘要 <code>{report.planDigest}</code></div>
      {report.budget && <div>计划记录 {report.budget.rows} 行，工作区 {report.budget.workspaceBytes.toLocaleString('zh-CN')} B</div>}
      {report.modelAudit && <ModelAudit key={report.requestId} doc={doc} audit={report.modelAudit} onFocus={onFocus} />}
    </>}
    {report?.nets && <details><summary>编译网络（{Object.keys(report.nets).length}）</summary>
      {Object.entries(report.nets).map(([node, pins]) => <div key={node}>{node} · {pins.join('、')}</div>)}
    </details>}
    {report?.sources && <details><summary>模型来源（{Object.keys(report.sources).length}）</summary>
      {Object.entries(report.sources).map(([id, src]) => <div key={id}>{id} · {src.path} · {src.source} {src.pointer}</div>)}
    </details>}
    <details><summary>编辑图网络与端子（{nets.length}）</summary>
      {nets.map(net => <button key={net.netId} type="button" className="btn" data-node={net.netId}
        onClick={() => onFocus(net.terminals.map(t => t.componentId), net.netId)}>
        {net.netId} · {net.terminals.map(t => t.componentId + '.' + t.pinId).join('、')}</button>)}
    </details>
    {report?.channels && <details><summary>编译记录通道（{report.channels.length}）</summary>
      <p>电压按第一节点减第二节点计算，支路电流以正端流向负端为正。</p>
      {report.channels.map(ch => <div key={ch.id}><code>{ch.id}</code> · {ch.unit} · {
        ch.side === 'left' ? '左极限' : ch.side === 'right' ? '右极限' : '连续值'}</div>)}
    </details>}
  </section>;
}
