import React, { useRef } from 'react';
import type {
  CenterTabId,
  DockLayoutState,
  LeftDockTabId,
  RightDockTabId,
} from '../workbenchState.js';

export interface DockLayoutProps {
  layout: DockLayoutState;
  diagramLabel?: string;
  onLayoutChange: (patch: Partial<DockLayoutState>) => void;
  leftTitle?: string;
  rightTitle?: string;
  leftProjectContent: React.ReactNode;
  leftProbesContent: React.ReactNode;
  leftLibraryContent: React.ReactNode;
  centerSchematicContent: React.ReactNode;
  centerScopeContent: React.ReactNode;
  centerTuningContent: React.ReactNode;
  centerL2Content?: React.ReactNode;
  centerSweepContent?: React.ReactNode;
  centerBatchContent?: React.ReactNode;
  rightInspectorContent: React.ReactNode;
  rightDiagnosticsContent: React.ReactNode;
  bottomContent?: React.ReactNode;
  diagnosticCount?: number;
  probeCount?: number;
}

export const DockLayout: React.FC<DockLayoutProps> = ({
  diagramLabel = '原理图',
  layout,
  onLayoutChange,
  leftProjectContent,
  leftProbesContent,
  leftLibraryContent,
  centerSchematicContent,
  centerScopeContent,
  centerTuningContent,
  centerL2Content,
  centerSweepContent,
  centerBatchContent,
  rightInspectorContent,
  rightDiagnosticsContent,
  bottomContent,
  diagnosticCount = 0,
  probeCount = 0,
}) => {
  const dragRef = useRef<{
    side: 'left' | 'right' | 'bottom';
    startCoord: number;
    startSize: number;
  } | null>(null);

  const startResize =
    (side: 'left' | 'right' | 'bottom'): React.PointerEventHandler<HTMLDivElement> =>
    (e) => {
      e.preventDefault();
      const startCoord = side === 'bottom' ? e.clientY : e.clientX;
      const startSize =
        side === 'left'
          ? layout.leftWidthPx
          : side === 'right'
            ? layout.rightWidthPx
            : layout.bottomHeightPx;
      dragRef.current = { side, startCoord, startSize };

      const onMove = (ev: PointerEvent) => {
        if (!dragRef.current) return;
        const cur = dragRef.current.side === 'bottom' ? ev.clientY : ev.clientX;
        const delta = cur - dragRef.current.startCoord;
        if (dragRef.current.side === 'left') {
          onLayoutChange({
            leftWidthPx: Math.max(200, Math.min(480, dragRef.current.startSize + delta)),
          });
        } else if (dragRef.current.side === 'right') {
          onLayoutChange({
            rightWidthPx: Math.max(240, Math.min(540, dragRef.current.startSize - delta)),
          });
        } else {
          onLayoutChange({
            bottomHeightPx: Math.max(120, Math.min(420, dragRef.current.startSize - delta)),
          });
        }
      };

      const onUp = () => {
        dragRef.current = null;
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
      };

      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
    };

  const setLeftTab = (leftTab: LeftDockTabId) => onLayoutChange({ leftTab, leftOpen: true });
  const setCenterTab = (centerTab: CenterTabId) => onLayoutChange({ centerTab });
  const setRightTab = (rightTab: RightDockTabId) => onLayoutChange({ rightTab, rightOpen: true });

  return (
    <div className="a3-dock-shell" data-testid="a3-dock-layout">
      <div className="a3-dock-row">
        {layout.leftOpen ? (
          <>
            <aside
              className="a3-dock-pane a3-dock-left"
              style={{ width: `${layout.leftWidthPx}px` }}
              aria-label="左侧停靠区"
            >
              <div className="dock-tab-bar">
                <button
                  type="button"
                  className={`dock-tab ${layout.leftTab === 'project' ? 'active' : ''}`}
                  onClick={() => setLeftTab('project')}
                  data-testid="dock-tab-project"
                >
                  工程
                </button>
                <button
                  type="button"
                  className={`dock-tab ${layout.leftTab === 'probes' ? 'active' : ''}`}
                  onClick={() => setLeftTab('probes')}
                  data-testid="dock-tab-probes"
                >
                  探针 ({probeCount})
                </button>
                <button
                  type="button"
                  className={`dock-tab ${layout.leftTab === 'library' ? 'active' : ''}`}
                  onClick={() => setLeftTab('library')}
                  data-testid="dock-tab-library"
                >
                  元件库
                </button>
                <button
                  type="button"
                  className="dock-collapse-btn"
                  title="折叠左侧停靠区"
                  onClick={() => onLayoutChange({ leftOpen: false })}
                >
                  «
                </button>
              </div>
              <div className="dock-body">
                {layout.leftTab === 'project' && leftProjectContent}
                {layout.leftTab === 'probes' && leftProbesContent}
                {layout.leftTab === 'library' && leftLibraryContent}
              </div>
            </aside>
            <div
              className="dock-splitter dock-splitter-v"
              onPointerDown={startResize('left')}
              title="拖动调整左侧面板宽度"
            />
          </>
        ) : (
          <div className="dock-collapsed-rail">
            <button
              type="button"
              className="dock-expand-btn"
              title="展开左侧停靠区"
              onClick={() => onLayoutChange({ leftOpen: true })}
            >
              »
            </button>
          </div>
        )}

        <main className="a3-dock-center">
          <div className="dock-tab-bar dock-center-tabs">
            <div className="dock-tabs-left">
              <button
                type="button"
                className={`dock-tab ${layout.centerTab === 'schematic' ? 'active' : ''}`}
                onClick={() => setCenterTab('schematic')}
                data-testid="tab-schematic"
              >
                {diagramLabel}
              </button>
              <button
                type="button"
                className={`dock-tab ${layout.centerTab === 'scope' ? 'active' : ''}`}
                onClick={() => setCenterTab('scope')}
                data-testid="tab-scope"
              >
                示波器
              </button>
              <button
                type="button"
                className={`dock-tab ${layout.centerTab === 'tuning' ? 'active' : ''}`}
                onClick={() => setCenterTab('tuning')}
                data-testid="tab-tuning"
              >
                波特图整定
              </button>
              <button
                type="button"
                className={`dock-tab ${layout.centerTab === 'l2' ? 'active' : ''}`}
                onClick={() => setCenterTab('l2')}
                data-testid="tab-l2"
              >
                模型与短窗
              </button>
              <button
                type="button"
                className={`dock-tab ${layout.centerTab === 'sweep' ? 'active' : ''}`}
                onClick={() => setCenterTab('sweep')}
                data-testid="tab-sweep"
              >
                扫频
              </button>
              <button
                type="button"
                className={`dock-tab ${layout.centerTab === 'batch' ? 'active' : ''}`}
                onClick={() => setCenterTab('batch')}
                data-testid="tab-batch"
              >
                批量运行
              </button>
            </div>
            <div className="dock-tabs-right">
              <button
                type="button"
                className={`dock-tab ${layout.bottomOpen ? 'active' : ''}`}
                onClick={() => onLayoutChange({ bottomOpen: !layout.bottomOpen })}
              >
                输出
              </button>
            </div>
          </div>

          <div className="dock-center-stage">
            {layout.centerTab === 'schematic' && centerSchematicContent}
            {layout.centerTab === 'scope' && centerScopeContent}
            {layout.centerTab === 'tuning' && centerTuningContent}
            {layout.centerTab === 'l2' && centerL2Content}
            {layout.centerTab === 'sweep' && centerSweepContent}
            {layout.centerTab === 'batch' && centerBatchContent}
          </div>

          {layout.bottomOpen && bottomContent && (
            <>
              <div
                className="dock-splitter dock-splitter-h"
                onPointerDown={startResize('bottom')}
                title="拖动调整底部面板高度"
              />
              <div
                className="a3-dock-bottom"
                style={{ height: `${layout.bottomHeightPx}px` }}
              >
                {bottomContent}
              </div>
            </>
          )}
        </main>

        {layout.rightOpen ? (
          <>
            <div
              className="dock-splitter dock-splitter-v"
              onPointerDown={startResize('right')}
              title="拖动调整右侧面板宽度"
            />
            <aside
              className="a3-dock-pane a3-dock-right"
              style={{ width: `${layout.rightWidthPx}px` }}
              aria-label="右侧停靠区"
            >
              <div className="dock-tab-bar">
                <button
                  type="button"
                  className={`dock-tab ${layout.rightTab === 'inspector' ? 'active' : ''}`}
                  onClick={() => setRightTab('inspector')}
                  data-testid="dock-tab-inspector"
                >
                  属性检查器
                </button>
                <button
                  type="button"
                  className={`dock-tab ${layout.rightTab === 'diagnostics' ? 'active' : ''}`}
                  onClick={() => setRightTab('diagnostics')}
                  data-testid="dock-tab-diagnostics"
                >
                  诊断 ({diagnosticCount})
                </button>
                <button
                  type="button"
                  className="dock-collapse-btn"
                  title="折叠右侧停靠区"
                  onClick={() => onLayoutChange({ rightOpen: false })}
                >
                  »
                </button>
              </div>
              <div className="dock-body">
                {layout.rightTab === 'inspector' && rightInspectorContent}
                {layout.rightTab === 'diagnostics' && rightDiagnosticsContent}
              </div>
            </aside>
          </>
        ) : (
          <div className="dock-collapsed-rail">
            <button
              type="button"
              className="dock-expand-btn"
              title="展开右侧停靠区"
              onClick={() => onLayoutChange({ rightOpen: true })}
            >
              «
            </button>
          </div>
        )}
      </div>
    </div>
  );
};
