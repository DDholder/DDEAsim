import type { SchematicDocument } from '@ddea/canvas';
import type { ControlInspection } from '../bridge.js';
import { capabilityDescription, controlCapability, controlTargets } from '../controlInspection.js';
import { componentLabel } from '../componentCatalog.js';

type Plan = NonNullable<ControlInspection['plan']>;
type Row = Record<string, unknown>;

function fields(value: unknown): Row {
  return value && typeof value === 'object' ? value as Row : {};
}

function location(row: Row) {
  return Array.isArray(row.path) && row.path.length ? row.path.join(' / ') : '根';
}

function end(value: unknown) {
  const row = fields(value);
  if ('initial' in row) return `初值 ${JSON.stringify(row.initial)}`;
  return [location(row), row.componentId, row.portId ?? row.channelId].filter(Boolean).join(' / ');
}

function describeBlock(row: Row) {
  const type = String(row.type);
  const capability = controlCapability(type);
  return <span title={capability ? capabilityDescription(capability) : undefined}>
    {location(row)} / {String(row.id)} · {componentLabel(type)} · 时钟 {String(row.clockId)}
    {capability?.requiresTrust && ' · 执行需原生授权'}
  </span>;
}

function describeRoute(row: Row) {
  const transfer = fields(row.transfer);
  return `${end(row.from)} → ${end(row.to)}` +
    (transfer.kind === 'hold' ? ' · 保持' : transfer.kind === 'decimate'
      ? ` · 抽取相位 ${transfer.phase} · ${transfer.filter === 'boxcar' ? '滑动平均' : '无滤波'}` : '');
}

function PlanExplanation({ plan }: { plan: Plan }) {
  return <div data-testid="control-inspection-plan" data-digest={plan.digest}>
    <div>计划版本 <code>{plan.version}</code></div>
    <div>结构摘要 <code>{plan.digest}</code></div>
    <details><summary>控制块（{plan.blocks.length}）</summary>
      {plan.blocks.map((item, index) => <div key={index}>{describeBlock(fields(item))}</div>)}
    </details>
    <details><summary>任务时钟（{plan.tasks.length}）</summary>
      {plan.tasks.map((item, index) => {
        const task = fields(item);
        return <div key={index}>{location(task)} / {String(task.clockId)} · 周期 {String(task.period)} s
          · 相位 {String(task.phase)} s · 优先级 {String(task.priority)} · 微步 {String(task.microstep)}</div>;
      })}
    </details>
    <details><summary>信号路径（{plan.routes.length}）</summary>
      {plan.routes.map((item, index) => <div key={index}>{describeRoute(fields(item))}</div>)}
    </details>
    <details><summary>工程来源（{plan.sources.length}）</summary>
      {plan.sources.map((item, index) => {
        const source = fields(item);
        return <div key={index}>{location(source)} · {String(source.source || source.projectId)} {String(source.pointer ?? '')}</div>;
      })}
    </details>
  </div>;
}

export function ControlInspectionPanel({ inspection, document, onFocus, pending, error, projection }: {
  inspection?: ControlInspection;
  document: SchematicDocument;
  onFocus: (ids: string[]) => void;
  pending?: boolean;
  error?: string;
  projection?: boolean;
}) {
  if (pending) return <div role="status" data-testid="control-inspection-pending">正在检查控制结构…</div>;
  if (error) return <div role="alert" className="sev-error" data-testid="control-inspection-error">{error}</div>;
  if (!inspection) return null;
  const { ok, mode, plan, migration, requiresTrust } = inspection;
  return <section className="circuit-review" data-testid="control-inspection"
    data-ok={ok} data-mode={mode} data-requires-trust={requiresTrust}>
    <strong className={ok ? undefined : 'sev-error'}>控制静态预检{ok ? '通过' : '未通过'} ·
      {{ draft: '编辑草稿', file: '工程文件', history: '历史快照' }[mode]}</strong>
    {inspection.source && <div>来源 {inspection.source}</div>}
    <div>仅检查结构，未运行仿真或用户模块。{requiresTrust && '执行原生模块前需另行授权。'}</div>
    {plan && <PlanExplanation plan={plan} />}
    {inspection.diagnostics.map((item, index) => {
      const ids = mode === 'history' ? [] : controlTargets(document, item);
      return <div key={index} className="signal-card" data-testid="control-diagnostic" data-code={item.code}>
        <code className="sev-error">{item.code}</code>
        <div>{item.message}</div>
        <div>源工程 {item.source} · 实例 {location(item)}
          {item.componentId && ` · 块 ${item.componentId}`}{item.portId && ` · 端口 ${item.portId}`}</div>
        {item.pointer && <code>{item.pointer}</code>}
        <div>{item.suggestion}</div>
        {!!ids.length && <button type="button" className="btn btn-xs" data-testid="control-diagnostic-focus"
          data-code={item.code} data-component-id={ids[0]} onClick={() => onFocus(ids)}>定位 {ids.join('、')}</button>}
      </div>;
    })}
    <details open={!!migration.changes.length || projection} data-testid="control-inspection-migration">
      <summary>迁移差异（只读）</summary>
      {projection && <div>本次仅将草稿接线和采样设置投影为统一控制图。原图和本地预览保持不变。</div>}
      {migration.changes.map((change, index) => <div key={index}>{change}</div>)}
      {!migration.changes.length && !projection && <div>{ok ? '无迁移差异。' : '检查未通过，尚未生成迁移差异。'}</div>}
    </details>
  </section>;
}
