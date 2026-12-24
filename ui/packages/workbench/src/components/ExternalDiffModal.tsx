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
            <strong>External Template Change Diff</strong>
            <span className={`badge ${diff.breaking ? 'badge-error' : 'badge-incomplete'}`}>
              {diff.breaking ? 'BREAKING PORT DIFF · RUN BLOCKED' : 'ADVISORY / MIGRATABLE'}
            </span>
          </div>
          <button type="button" className="btn btn-xs" onClick={onClose}>
            Close
          </button>
        </div>

        <div className="a3-modal-body">
          <div className="preservation-banner" data-testid="edits-preserved-banner">
            Unsaved parent edits ({dirtyEditCount} model revision(s)) and {overrideCount} instance /
            path override(s) remain preserved in memory.
          </div>

          {diff.breaking && (
            <div className="error-banner">
              <strong>Run Blocked:</strong> One or more external template port changes break
              existing parent connections (<code>reference.port_breaking</code>). Reconnect or
              restore compatible ports before running.
            </div>
          )}

          {diff.items.length === 0 ? (
            <div className="empty-hint">No external template modifications detected.</div>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th>Source</th>
                  <th>Project ID</th>
                  <th>Change</th>
                  <th>Code</th>
                  <th>Breaking</th>
                  <th>Message</th>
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
                      {item.breaking ? 'YES' : item.migratable ? 'Migratable' : 'No'}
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
                Affected Connections ({diff.affectedConnections.length})
              </div>
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Owner Path</th>
                    <th>From</th>
                    <th>To</th>
                    <th>Reason</th>
                  </tr>
                </thead>
                <tbody>
                  {diff.affectedConnections.map((conn, idx) => (
                    <tr key={idx}>
                      <td>{conn.ownerPath || 'root'}</td>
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
            Re-check Disk Templates
          </button>
          <button type="button" className="btn btn-primary" onClick={onClose}>
            Keep Parent Edits &amp; Dismiss
          </button>
        </div>
      </div>
    </div>
  );
};
