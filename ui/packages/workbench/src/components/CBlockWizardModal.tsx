import React, { useEffect, useState } from 'react';
import type { CBlockSpec, ComponentDecl, PortDtype } from '@ddea/canvas';
import {
  toCBlockHeaderSpec,
  type CBlockField,
  type CBlockHeaderDiff,
  type CBlockHeaderSpec,
  type DiagnosticItem,
} from '../bridge.js';

export interface CBlockWizardModalProps {
  open: boolean;
  component: ComponentDecl | null;
  generatedHeader: string;
  pendingDiff: CBlockHeaderDiff | null;
  diagnostics: DiagnosticItem[];
  onGenerateHeader: (spec: CBlockHeaderSpec) => void;
  onImportHeader: (portTable: CBlockHeaderSpec, headerText?: string) => void;
  onConfirmApply: (spec: CBlockSpec) => void;
  onClose: () => void;
}

type SectionKey = 'params' | 'inputs' | 'outputs' | 'state';

const DTYPES: PortDtype[] = ['double', 'float', 'int32_t', 'uint8_t'];

function initialSpecFromComponent(comp: ComponentDecl | null): CBlockHeaderSpec {
  if (!comp) {
    return { blockName: 'custom_block', params: [], inputs: [], outputs: [], state: [] };
  }
  if (comp.cblock) {
    return toCBlockHeaderSpec(comp.cblock);
  }
  return {
    blockName:
      typeof comp.blockName === 'string' && comp.blockName.trim() ? comp.blockName : comp.id,
    params: [{ id: 'kp', dtype: 'double', width: 1 }],
    inputs: [{ id: 'u', dtype: 'double', width: 1 }],
    outputs: [{ id: 'y', dtype: 'double', width: 1 }],
    state: [{ id: 'x', dtype: 'double', width: 1 }],
  };
}

export function resolveImportHeaderText(headerInput: string): string | undefined {
  return headerInput.trim() ? headerInput : undefined;
}

export const CBlockWizardModal: React.FC<CBlockWizardModalProps> = ({
  open,
  component,
  generatedHeader,
  pendingDiff,
  diagnostics,
  onGenerateHeader,
  onImportHeader,
  onConfirmApply,
  onClose,
}) => {
  const [spec, setSpec] = useState<CBlockHeaderSpec>(() => initialSpecFromComponent(component));
  const [headerInput, setHeaderInput] = useState<string>(generatedHeader);

  useEffect(() => {
    if (open) {
      setSpec(initialSpecFromComponent(component));
    }
  }, [open, component?.id]);

  useEffect(() => {
    if (generatedHeader) {
      setHeaderInput(generatedHeader);
    }
  }, [generatedHeader]);

  if (!open || !component) return null;

  const updateField = (section: SectionKey, idx: number, patch: Partial<CBlockField>) => {
    setSpec((prev) => ({
      ...prev,
      [section]: prev[section].map((item, i) => (i === idx ? { ...item, ...patch } : item)),
    }));
  };

  const addField = (section: SectionKey) => {
    setSpec((prev) => ({
      ...prev,
      [section]: [
        ...prev[section],
        {
          id: `${section.slice(0, 1)}_${prev[section].length + 1}`,
          dtype: 'double',
          width: 1,
        },
      ],
    }));
  };

  const removeField = (section: SectionKey, idx: number) => {
    setSpec((prev) => ({
      ...prev,
      [section]: prev[section].filter((_, i) => i !== idx),
    }));
  };

  const handleConfirm = () => {
    const sourceSpec = pendingDiff ? pendingDiff.parsedSpec : spec;
    const mergedSpec: CBlockSpec = {
      blockName: sourceSpec.blockName,
      params: sourceSpec.params,
      inputs: sourceSpec.inputs,
      outputs: sourceSpec.outputs,
      state: sourceSpec.state,
    };
    onConfirmApply(mergedSpec);
  };

  const diffHasChanges =
    pendingDiff !== null &&
    (pendingDiff.added.length > 0 ||
      pendingDiff.removed.length > 0 ||
      pendingDiff.typeChanged.length > 0 ||
      pendingDiff.widthChanged.length > 0);

  return (
    <div className="a3-modal-backdrop" role="dialog" aria-modal="true" data-testid="cblock-wizard-modal">
      <div className="a3-modal-card a3-modal-xl">
        <div className="a3-modal-header">
          <div>
            <strong>C-Block Header &amp; Port Diff Wizard</strong>
            <span className="badge badge-mode">{component.id}</span>
          </div>
          <button type="button" className="btn btn-xs" onClick={onClose}>
            Close
          </button>
        </div>

        <div className="a3-modal-body cblock-wizard-grid">
          <div className="cblock-left-col">
            <label className="inspector-field">
              <span>blockName (C99 identifier)</span>
              <input
                type="text"
                className="a3-input"
                value={spec.blockName}
                onChange={(e) => setSpec((p) => ({ ...p, blockName: e.target.value }))}
              />
            </label>

            {(['params', 'inputs', 'outputs', 'state'] as SectionKey[]).map((sec) => (
              <div key={sec} className="cblock-section-box">
                <div className="panel-title-row">
                  <span className="panel-title">
                    {sec} ({spec[sec].length})
                  </span>
                  <button type="button" className="btn btn-xs" onClick={() => addField(sec)}>
                    + Add
                  </button>
                </div>
                {spec[sec].map((f, idx) => (
                  <div key={`${sec}-${idx}`} className="cblock-field-row">
                    <input
                      type="text"
                      className="a3-input a3-input-sm"
                      value={f.id}
                      onChange={(e) => updateField(sec, idx, { id: e.target.value })}
                      aria-label={`${sec} field id`}
                    />
                    <select
                      className="a3-input a3-input-sm"
                      value={f.dtype}
                      onChange={(e) => updateField(sec, idx, { dtype: e.target.value as PortDtype })}
                      aria-label={`${sec} field dtype`}
                    >
                      {DTYPES.map((dt) => (
                        <option key={dt} value={dt}>
                          {dt}
                        </option>
                      ))}
                    </select>
                    <input
                      type="number"
                      min={1}
                      className="a3-input a3-input-xs"
                      value={f.width}
                      onChange={(e) => {
                        const w = Math.max(1, Math.floor(Number(e.target.value) || 1));
                        updateField(sec, idx, { width: w });
                      }}
                      aria-label={`${sec} field width`}
                    />
                    <button
                      type="button"
                      className="btn btn-xs"
                      onClick={() => removeField(sec, idx)}
                    >
                      ×
                    </button>
                  </div>
                ))}
              </div>
            ))}
          </div>

          <div className="cblock-right-col">
            <div className="panel-title-row">
              <span className="panel-title">C99 Header (.h)</span>
              <div className="toolbar-group">
                <button
                  type="button"
                  className="btn btn-xs"
                  onClick={() => onGenerateHeader(spec)}
                  data-testid="cblock-generate-btn"
                >
                  Generate C99 Header
                </button>
                <button
                  type="button"
                  className="btn btn-xs btn-primary"
                  onClick={() => onImportHeader(spec, resolveImportHeaderText(headerInput))}
                  data-testid="cblock-import-diff-btn"
                >
                  Import &amp; Diff .h
                </button>
              </div>
            </div>

            <textarea
              className="cblock-header-textarea"
              value={headerInput}
              onChange={(e) => setHeaderInput(e.target.value)}
              placeholder="Click Generate C99 Header or paste external .h declarations here..."
              spellCheck={false}
            />

            {diagnostics.length > 0 && (
              <div className="error-banner">
                <ul className="diag-list">
                  {diagnostics.map((d, i) => (
                    <li key={i}>
                      <code>{d.code ?? 'cblock'}</code>
                      {d.line ? ` (line ${d.line})` : ''}: {d.message}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {pendingDiff && (
              <div className="cblock-diff-box" data-testid="cblock-diff-result">
                <div className="panel-title">
                  Header Diff Summary ({diffHasChanges ? 'Changes Pending Confirmation' : 'In Sync'})
                </div>
                <div className="diff-pill-row">
                  <span className="badge badge-complete">Added: {pendingDiff.added.length}</span>
                  <span className="badge badge-error">Removed: {pendingDiff.removed.length}</span>
                  <span className="badge badge-incomplete">
                    Type Changed: {pendingDiff.typeChanged.length}
                  </span>
                  <span className="badge badge-incomplete">
                    Width Changed: {pendingDiff.widthChanged.length}
                  </span>
                  <span className="badge badge-mode">
                    Unchanged: {pendingDiff.unchanged.length}
                  </span>
                </div>
                {(pendingDiff.added.length > 0 ||
                  pendingDiff.removed.length > 0 ||
                  pendingDiff.typeChanged.length > 0 ||
                  pendingDiff.widthChanged.length > 0) && (
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Change</th>
                        <th>Section</th>
                        <th>Field</th>
                        <th>Detail</th>
                      </tr>
                    </thead>
                    <tbody>
                      {pendingDiff.added.map((e, i) => (
                        <tr key={`add-${i}`}>
                          <td className="sev-info">+ added</td>
                          <td>{e.section}</td>
                          <td>{e.id}</td>
                          <td>
                            {e.dtype}[{e.width}]
                          </td>
                        </tr>
                      ))}
                      {pendingDiff.removed.map((e, i) => (
                        <tr key={`rem-${i}`}>
                          <td className="sev-error">- removed</td>
                          <td>{e.section}</td>
                          <td>{e.id}</td>
                          <td>
                            {e.dtype}[{e.width}]
                          </td>
                        </tr>
                      ))}
                      {pendingDiff.typeChanged.map((e, i) => (
                        <tr key={`typ-${i}`}>
                          <td className="sev-warning">~ type</td>
                          <td>{e.section}</td>
                          <td>{e.id}</td>
                          <td>
                            {e.oldDtype} → {e.newDtype}
                          </td>
                        </tr>
                      ))}
                      {pendingDiff.widthChanged.map((e, i) => (
                        <tr key={`wid-${i}`}>
                          <td className="sev-warning">~ width</td>
                          <td>{e.section}</td>
                          <td>{e.id}</td>
                          <td>
                            [{e.oldWidth}] → [{e.newWidth}]
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                )}
              </div>
            )}
          </div>
        </div>

        <div className="a3-modal-footer">
          <button type="button" className="btn" onClick={onClose}>
            Cancel (Discard Diff)
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={handleConfirm}
            data-testid="cblock-confirm-apply-btn"
          >
            Confirm &amp; Apply Ports to {component.id}
          </button>
        </div>
      </div>
    </div>
  );
};
