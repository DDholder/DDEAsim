import type { PointerEventHandler, ReactNode } from 'react';
import type { CenterTabId, DockLayoutState } from '../workbenchState.js';
import { Icon, StudioDialog, type PanelId } from './StudioTools.js';

export interface DockLayoutProps {
  layout: DockLayoutState;
  diagramLabel: string;
  panel: PanelId | null;
  closePanel: () => void;
  onLayoutChange: (patch: Partial<DockLayoutState>) => void;
  leftProjectContent: ReactNode;
  leftProbesContent: ReactNode;
  leftLibraryContent: ReactNode;
  centerSchematicContent: ReactNode;
  centerScopeContent: ReactNode;
  centerTuningContent: ReactNode;
  centerL2Content?: ReactNode;
  centerSweepContent?: ReactNode;
  centerBatchContent?: ReactNode;
  rightInspectorContent: ReactNode;
  rightDiagnosticsContent: ReactNode;
  bottomContent?: ReactNode;
}

export function DockLayout(props: DockLayoutProps) {
  const { layout, onLayoutChange, panel, bottomContent } = props;
  const resize = (side: 'left' | 'bottom'): PointerEventHandler<HTMLDivElement> => e => {
    e.preventDefault();
    const bar = e.currentTarget;
    bar.setPointerCapture(e.pointerId);
    const x = e.clientX, y = e.clientY;
    bar.onpointermove = ev => onLayoutChange(side === 'left'
      ? { leftWidthPx: Math.max(210, Math.min(480, layout.leftWidthPx + ev.clientX - x)) }
      : { bottomHeightPx: Math.max(120, Math.min(420, layout.bottomHeightPx + y - ev.clientY)) });
    bar.onlostpointercapture = () => { bar.onpointermove = null; };
  };
  const tabs = [
    ['schematic', props.diagramLabel, 'model', props.centerSchematicContent],
    ['scope', '示波器 ↗', 'scope', props.centerScopeContent],
    ['tuning', '波特图整定', 'graph', props.centerTuningContent],
    ['l2', '模型与短窗', 'chip', props.centerL2Content],
    ['sweep', '扫频', 'probe', props.centerSweepContent],
    ['batch', '批量运行', 'batch', props.centerBatchContent],
  ] as const;
  const dialogs = {
    project: ['工程管理', props.leftProjectContent], probes: ['示波器与工程探针', props.leftProbesContent],
    inspector: ['元件与模型设置', props.rightInspectorContent], diagnostics: ['诊断详情', props.rightDiagnosticsContent],
  } as const;
  const dialog = panel && panel in dialogs ? dialogs[panel as keyof typeof dialogs] : null;
  const select = (centerTab: CenterTabId) => onLayoutChange({ centerTab });
  return <div className="a3-dock-shell" data-testid="a3-dock-layout">
    <div className="a3-dock-row">
      {layout.leftOpen && layout.centerTab === 'schematic' && <>
        <aside className="a3-dock-pane a3-dock-left" style={{ width: layout.leftWidthPx }} aria-label="元件库">
          <div className="library-heading">元件库<button type="button" onClick={() => onLayoutChange({ leftOpen: false })} title="收起元件库" aria-label="收起元件库">«</button></div>
          {props.leftLibraryContent}
        </aside>
        <div className="dock-splitter dock-splitter-v" onPointerDown={resize('left')} title="拖动调整元件库宽度" />
      </>}
      <main className="a3-dock-center">
        <nav className="dock-tab-bar dock-center-tabs" aria-label="工作视图">
          <div className="dock-tabs-left">
            {tabs.map(([id, label, icon]) => <button type="button" key={id} data-testid={`tab-${id}`}
              className={`dock-tab ${layout.centerTab === id ? 'active' : ''}`} aria-pressed={layout.centerTab === id}
              onClick={() => select(id)}><Icon name={icon} />{label}</button>)}
          </div>
          {bottomContent && <button type="button" className="dock-tab" aria-pressed={layout.bottomOpen}
            onClick={() => onLayoutChange({ bottomOpen: !layout.bottomOpen })}><Icon name="scope" />{layout.bottomOpen ? '收起输出' : '输出'}</button>}
        </nav>
        <div className="dock-center-stage">{tabs.find(([id]) => layout.centerTab === id)?.[3]}</div>
        {layout.bottomOpen && bottomContent && <>
          <div className="dock-splitter dock-splitter-h" onPointerDown={resize('bottom')} title="拖动调整输出高度" />
          <div className="a3-dock-bottom" style={{ height: layout.bottomHeightPx }}>{bottomContent}</div>
        </>}
      </main>
    </div>
    {dialog && <StudioDialog key={panel} title={dialog[0]} onClose={props.closePanel}>{dialog[1]}</StudioDialog>}
  </div>;
}
