import React, { useState } from 'react';
import type { ProbeItem, ProbeTreeNode } from '../bridge.js';

export interface ProbeTreePanelProps {
  probeTree: ProbeTreeNode | null;
  selectedProbeKeys: readonly string[];
  highlightedProbeKey: string | null;
  onToggleProbeKey: (persistentKey: string) => void;
  onHighlightProbeKey: (persistentKey: string) => void;
  onRenameRootProbe: (probeId: string, nextName: string) => void;
  onAddProbe?: () => void;
}

interface ProbeNodeViewProps {
  node: ProbeTreeNode;
  depth: number;
  selectedSet: Set<string>;
  highlightedKey: string | null;
  onToggleProbeKey: (persistentKey: string) => void;
  onHighlightProbeKey: (persistentKey: string) => void;
  onRenameRootProbe: (probeId: string, nextName: string) => void;
}

const ProbeRow: React.FC<{
  probe: ProbeItem;
  canRename: boolean;
  checked: boolean;
  highlighted: boolean;
  onToggle: () => void;
  onHighlight: () => void;
  onRename: (nextName: string) => void;
}> = ({ probe, canRename, checked, highlighted, onToggle, onHighlight, onRename }) => {
  const [editing, setEditing] = useState(false);
  const [draftName, setDraftName] = useState(probe.name);

  const commit = () => {
    const trimmed = draftName.trim();
    if (trimmed && trimmed !== probe.name) {
      onRename(trimmed);
    }
    setEditing(false);
  };

  return (
    <div
      className={`probe-leaf-row ${highlighted ? 'highlighted' : ''}`}
      data-probe-key={probe.key}
      onClick={onHighlight}
    >
      <div className="probe-leaf-top">
        <label className="probe-check-label" onClick={(e) => e.stopPropagation()}>
          <input
            type="checkbox"
            checked={checked}
            onChange={onToggle}
            aria-label={`Toggle probe ${probe.key}`}
          />
          {editing ? (
            <input
              type="text"
              className="a3-input a3-input-sm"
              value={draftName}
              onChange={(e) => setDraftName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') commit();
                if (e.key === 'Escape') {
                  setDraftName(probe.name);
                  setEditing(false);
                }
              }}
              autoFocus
            />
          ) : (
            <span className="probe-display-name">{probe.name}</span>
          )}
        </label>
        {canRename && (
          <div className="probe-actions" onClick={(e) => e.stopPropagation()}>
            {editing ? (
              <button type="button" className="btn btn-xs btn-primary" onClick={commit}>
                Save
              </button>
            ) : (
              <button
                type="button"
                className="btn btn-xs"
                onClick={() => {
                  setDraftName(probe.name);
                  setEditing(true);
                }}
              >
                Rename
              </button>
            )}
          </div>
        )}
      </div>
      <div className="probe-leaf-meta">
        <code className="probe-key-badge" title="Persistent scope channel key">
          key={probe.key}
        </code>
        <span>
          {probe.unit} · {probe.dtype} · {probe.side}
        </span>
      </div>
    </div>
  );
};

const ProbeNodeBranch: React.FC<ProbeNodeViewProps> = ({
  node,
  depth,
  selectedSet,
  highlightedKey,
  onToggleProbeKey,
  onHighlightProbeKey,
  onRenameRootProbe,
}) => {
  const isRoot = node.instancePath === '';
  return (
    <div className="probe-tree-branch" style={{ paddingLeft: depth > 0 ? 10 : 0 }}>
      <div className="probe-tree-node-hdr">
        <span className="probe-node-title">
          {isRoot ? `Root (${node.projectId})` : `${node.instancePath} → ${node.projectId}`}
        </span>
        <span className="badge badge-mode">{node.kind}</span>
      </div>

      {node.probes.length === 0 && node.children.length === 0 && (
        <div className="empty-hint">No probes in this node.</div>
      )}

      {node.probes.map((probe) => (
        <ProbeRow
          key={probe.key}
          probe={probe}
          canRename={isRoot}
          checked={selectedSet.has(probe.key)}
          highlighted={highlightedKey === probe.key}
          onToggle={() => onToggleProbeKey(probe.key)}
          onHighlight={() => onHighlightProbeKey(probe.key)}
          onRename={(nextName) => onRenameRootProbe(probe.probeId, nextName)}
        />
      ))}

      {node.children.map((child) => (
        <ProbeNodeBranch
          key={child.nodeId || child.instancePath}
          node={child}
          depth={depth + 1}
          selectedSet={selectedSet}
          highlightedKey={highlightedKey}
          onToggleProbeKey={onToggleProbeKey}
          onHighlightProbeKey={onHighlightProbeKey}
          onRenameRootProbe={onRenameRootProbe}
        />
      ))}
    </div>
  );
};

export const ProbeTreePanel: React.FC<ProbeTreePanelProps> = ({
  probeTree,
  selectedProbeKeys,
  highlightedProbeKey,
  onToggleProbeKey,
  onHighlightProbeKey,
  onRenameRootProbe,
  onAddProbe,
}) => {
  const selectedSet = new Set(selectedProbeKeys);

  return (
    <div className="probe-tree-panel" data-testid="probe-tree-panel">
      <div className="panel-title-row">
        <span className="panel-title">Hierarchical Probe Tree</span>
        {onAddProbe && (
          <button type="button" className="btn btn-xs" onClick={onAddProbe}>
            + Probe
          </button>
        )}
      </div>
      <div className="probe-tree-note">
        Renaming a probe updates display labels while preserving its persistent{' '}
        <code>instancePath/probeId</code> scope key.
      </div>
      {!probeTree ? (
        <div className="empty-hint">Open or validate a project to view its ProbeTree.</div>
      ) : (
        <ProbeNodeBranch
          node={probeTree}
          depth={0}
          selectedSet={selectedSet}
          highlightedKey={highlightedProbeKey}
          onToggleProbeKey={onToggleProbeKey}
          onHighlightProbeKey={onHighlightProbeKey}
          onRenameRootProbe={onRenameRootProbe}
        />
      )}
    </div>
  );
};
