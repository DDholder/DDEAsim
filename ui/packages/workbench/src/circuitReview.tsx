import { useEffect, useMemo, useState, type RefObject } from 'react';
import { computeModelDigest, type SchematicDocument, type SchematicValidationResult } from '@ddea/canvas';
import type { CircuitCompileReport, DiagnosticItem, WorkbenchBridge } from './bridge.js';
import { isCircuitL1 } from './circuitExperiment.js';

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
