import React from 'react';
import type { ExternalDiffPayload } from '../bridge.js';

export interface ExternalDiffModalProps {
  open: boolean;
  diff: ExternalDiffPayload | null;
  dirtyEditCount: number;
  overrideCount: number;
  onRecheck: () => void;
  onClose: () => void;
}

export const ExternalDiffModal: React.FC<ExternalDiffModalProps> = ({
  open,
  diff,
  dirtyEditCount,
  overrideCount,
  onRecheck,
  onClose,
}) => {
  if (!open || !diff) return null;

  return (
    <div className="a3-modal-backdrop" role="dialog" aria-modal="true" data-testid="external-diff-modal">
      <div className="a3-modal-card a3-modal-wide">
        <div className="a3-modal-header">
          <div>
            <strong>外部模板变更差异</strong>
            <span className={`badge ${diff.breaking ? 'badge-error' : 'badge-incomplete'}`}>
              {diff.breaking ? '破坏性端口变更 · 已阻止运行' : '提示 / 可迁移'}
            </span>
          </div>
          <button type="button" className="btn btn-xs" onClick={onClose}>
            关闭
          </button>
        </div>

        <div className="a3-modal-body">
          <div className="preservation-banner" data-testid="edits-preserved-banner">
            未保存的父工程编辑（{dirtyEditCount} 次模型修订）与 {overrideCount} 项实例/路径覆盖均已保留在内存中。
          </div>

          {diff.breaking && (
            <div className="error-banner">
              <strong>已阻止运行：</strong>一个或多个外部模板端口变更破坏了现有父工程连接（
              <code>reference.port_breaking</code>）。请在运行前重新连线或恢复兼容端口。
            </div>
          )}

          {diff.items.length === 0 ? (
            <div className="empty-hint">未检测到外部模板修改。</div>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th>来源文件</th>
                  <th>工程 ID</th>
                  <th>变更类型</th>
                  <th>诊断码</th>
                  <th>破坏性</th>
                  <th>说明</th>
                </tr>
              </thead>
              <tbody>
                {diff.items.map((item, idx) => (
                  <tr key={`${item.source}-${idx}`}>
                    <td>
                      <code>{item.source}</code>
                    </td>
                    <td>{item.projectId}</td>
                    <td>{item.changeType}</td>
                    <td>
                      <code>{item.code}</code>
                    </td>
                    <td className={item.breaking ? 'sev-error' : 'sev-info'}>
                      {item.breaking ? '是' : item.migratable ? '可迁移' : '否'}
                    </td>
                    <td className="diag-msg-cell">{item.message}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          {diff.affectedConnections.length > 0 && (
            <div className="diff-section">
              <div className="panel-title">
                受影响的连接 ({diff.affectedConnections.length})
              </div>
              <table className="data-table">
                <thead>
                  <tr>
                    <th>所属路径</th>
                    <th>起点</th>
                    <th>终点</th>
                    <th>原因</th>
                  </tr>
                </thead>
                <tbody>
                  {diff.affectedConnections.map((conn, idx) => (
                    <tr key={idx}>
                      <td>{conn.ownerPath || '根工程'}</td>
                      <td>
                        <code>
                          {conn.fromInstance}:{conn.fromPort}
                        </code>
                      </td>
                      <td>
                        <code>
                          {conn.toInstance}:{conn.toPort}
                        </code>
                      </td>
                      <td className="diag-msg-cell">{conn.reason}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>

        <div className="a3-modal-footer">
          <button type="button" className="btn" onClick={onRecheck}>
            重新检查磁盘模板
          </button>
          <button type="button" className="btn btn-primary" onClick={onClose}>
            保留父工程编辑并关闭
          </button>
        </div>
      </div>
    </div>
  );
};
