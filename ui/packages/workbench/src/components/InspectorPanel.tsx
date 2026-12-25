import React, { useState } from 'react';
import {
  createUpdateComponentPropsCommand,
  createUpdateOverridesCommand,
  getDefaultL2Pins,
  isSwitchingDeviceType,
  type CanvasCommand,
  type ComponentDecl,
  type FidelityLevel,
  type InstanceDecl,
  type L2DeviceConfig,
  type ParasiticPolicy,
  type PathOverrideDecl,
  type SchematicDocument,
} from '@ddea/canvas';

export interface InspectorPanelProps {
  document: SchematicDocument;
  selectedIds: readonly string[];
  readOnly?: boolean;
  onExecuteCommand: (command: CanvasCommand) => void;
  onOpenCBlockWizard: (component: ComponentDecl) => void;
  onOpenPeerEditor: (instance: InstanceDecl) => void;
  onPreviewModelDiff?: () => void;
}

const NUMERIC_COMPONENT_KEYS = [
  'value',
  'kp',
  'ki',
  'kd',
  'filterRadS',
  'gain',
  'tau',
  'bias',
  'initialIntegral',
  'min',
  'max',
  'target',
  'vin',
  'l',
  'c',
  'rLoad',
  'duty',
  'switchingHz',
];

function createUpdatePathOverridesCommand(
  nextPathOverrides: PathOverrideDecl[],
): CanvasCommand {
  let prevPathOverrides: PathOverrideDecl[] | undefined;
  return {
    label: 'Update path overrides',
    category: 'model',
    apply: (doc) => {
      prevPathOverrides = doc.pathOverrides ? structuredClone(doc.pathOverrides) : undefined;
      return {
        ...doc,
        pathOverrides: structuredClone(nextPathOverrides),
      };
    },
    revert: (doc) => ({
      ...doc,
      pathOverrides: prevPathOverrides,
    }),
  };
}

export const InspectorPanel: React.FC<InspectorPanelProps> = ({
  document,
  selectedIds,
  readOnly = false,
  onExecuteCommand,
  onOpenCBlockWizard,
  onOpenPeerEditor,
  onPreviewModelDiff,
}) => {
  const [newOverrideKey, setNewOverrideKey] = useState('');
  const [newOverrideVal, setNewOverrideVal] = useState('0');
  const [newPathStr, setNewPathStr] = useState('');
  const [newPathParam, setNewPathParam] = useState('kp');
  const [newPathVal, setNewPathVal] = useState('0.02');

  const primaryId = selectedIds.length > 0 ? selectedIds[0] : null;
  const selectedComp = primaryId
    ? (document.components ?? []).find((c) => c.id === primaryId)
    : undefined;
  const selectedInst = primaryId
    ? (document.instances ?? []).find((i) => i.instanceId === primaryId)
    : undefined;

  const declaredParams = document.parameters ?? [];

  if (selectedComp) {
    const editableNumbers = NUMERIC_COMPONENT_KEYS.filter(
      (k) => typeof selectedComp[k] === 'number',
    );
    return (
      <div className="inspector-panel" data-testid="inspector-component">
        <div className="panel-title">Component: {selectedComp.id}</div>
        <div className="inspector-kv">
          <span>Type</span>
          <code>{selectedComp.type}</code>
        </div>
        {selectedComp.clockId && (
          <div className="inspector-kv">
            <span>Clock</span>
            <code>{selectedComp.clockId}</code>
          </div>
        )}

        {editableNumbers.map((key) => (
          <label key={key} className="inspector-field">
            <span>{key}</span>
            <input
              type="number"
              step="any"
              className="a3-input"
              disabled={readOnly}
              value={Number(selectedComp[key])}
              onChange={(e) => {
                const parsed = Number(e.target.value);
                if (Number.isFinite(parsed)) {
                  onExecuteCommand(createUpdateComponentPropsCommand(selectedComp.id, { [key]: parsed }));
                }
              }}
            />
          </label>
        ))}

        {Array.isArray(selectedComp.num) && (
          <label className="inspector-field">
            <span>num (comma-sep)</span>
            <input
              type="text"
              className="a3-input"
              disabled={readOnly}
              value={(selectedComp.num as number[]).join(', ')}
              onChange={(e) => {
                const arr = e.target.value
                  .split(',')
                  .map((s) => Number(s.trim()))
                  .filter((n) => Number.isFinite(n));
                if (arr.length > 0) {
                  onExecuteCommand(createUpdateComponentPropsCommand(selectedComp.id, { num: arr }));
                }
              }}
            />
          </label>
        )}

        {Array.isArray(selectedComp.den) && (
          <label className="inspector-field">
            <span>den (comma-sep)</span>
            <input
              type="text"
              className="a3-input"
              disabled={readOnly}
              value={(selectedComp.den as number[]).join(', ')}
              onChange={(e) => {
                const arr = e.target.value
                  .split(',')
                  .map((s) => Number(s.trim()))
                  .filter((n) => Number.isFinite(n));
                if (arr.length > 0) {
                  onExecuteCommand(createUpdateComponentPropsCommand(selectedComp.id, { den: arr }));
                }
              }}
            />
          </label>
        )}

        {selectedComp.type === 'CBlock' && (
          <div className="inspector-section">
            <div className="panel-title">C-Block Port Table</div>
            <div className="inspector-kv">
              <span>blockName</span>
              <code>{selectedComp.cblock?.blockName ?? selectedComp.id}</code>
            </div>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => onOpenCBlockWizard(selectedComp)}
              data-testid="open-cblock-wizard-btn"
            >
              Open C-Block Header &amp; Diff Wizard…
            </button>
          </div>
        )}

        {isSwitchingDeviceType(selectedComp.type) && (() => {
          const l2Cfg: L2DeviceConfig = selectedComp.l2Config ?? {};
          const isDiode = selectedComp.type.toLowerCase() === 'diode';
          const defaultPins = getDefaultL2Pins(selectedComp.type);
          const schematicPins = isDiode ? ['p', 'n'] : ['p', 'n', 'drive'];
          const pinMap = l2Cfg.pinMap ?? {};
          const updateL2Cfg = (patch: Partial<L2DeviceConfig>) => {
            onExecuteCommand(
              createUpdateComponentPropsCommand(selectedComp.id, {
                l2Config: { ...l2Cfg, ...patch },
              }),
            );
          };
          return (
            <div className="inspector-section" data-testid="inspector-l2-binding">
              <div className="panel-title">L1 / L2 Device Model Binding</div>
              <div className="inspector-kv">
                <span>L1 Model</span>
                <code>{selectedComp.model ?? '—'}</code>
              </div>
              <label className="inspector-field">
                <span>L2 Model Card / SPICE (.json / .lib)</span>
                <input
                  type="text"
                  className="a3-input a3-input-sm"
                  disabled={readOnly}
                  data-testid="inspector-l2-model-input"
                  placeholder="e.g. sic_mosfet_1200v.model.json"
                  value={selectedComp.l2Model ?? ''}
                  onChange={(e) =>
                    onExecuteCommand(
                      createUpdateComponentPropsCommand(selectedComp.id, {
                        l2Model: e.target.value,
                      }),
                    )
                  }
                />
              </label>
              <label className="inspector-field">
                <span>Subckt Name</span>
                <input
                  type="text"
                  className="a3-input a3-input-sm"
                  disabled={readOnly}
                  data-testid="inspector-l2-subckt-input"
                  placeholder="e.g. SIC_MOS_1200V"
                  value={l2Cfg.subckt ?? ''}
                  onChange={(e) => updateL2Cfg({ subckt: e.target.value })}
                />
              </label>
              {!isDiode && (
                <label className="inspector-field">
                  <span>Drive Return Ref (driveRef)</span>
                  <input
                    type="text"
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    data-testid="inspector-l2-driveref-input"
                    placeholder="e.g. S or sw"
                    value={l2Cfg.driveRef ?? ''}
                    onChange={(e) => updateL2Cfg({ driveRef: e.target.value })}
                  />
                </label>
              )}
              <div className="inline-add-row">
                <label className="inspector-field" style={{ flex: 1 }}>
                  <span>Rg,on (Ω)</span>
                  <input
                    type="number"
                    step="any"
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    value={l2Cfg.rgOnOhm ?? ''}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      updateL2Cfg({ rgOnOhm: Number.isFinite(v) ? v : undefined });
                    }}
                  />
                </label>
                <label className="inspector-field" style={{ flex: 1 }}>
                  <span>Rg,off (Ω)</span>
                  <input
                    type="number"
                    step="any"
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    value={l2Cfg.rgOffOhm ?? ''}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      updateL2Cfg({ rgOffOhm: Number.isFinite(v) ? v : undefined });
                    }}
                  />
                </label>
              </div>
              <div className="inline-add-row">
                <label className="inspector-field" style={{ flex: 1 }}>
                  <span>Vgs,on (V)</span>
                  <input
                    type="number"
                    step="any"
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    value={l2Cfg.vgsOnV ?? ''}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      updateL2Cfg({ vgsOnV: Number.isFinite(v) ? v : undefined });
                    }}
                  />
                </label>
                <label className="inspector-field" style={{ flex: 1 }}>
                  <span>Vgs,off (V)</span>
                  <input
                    type="number"
                    step="any"
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    value={l2Cfg.vgsOffV ?? ''}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      updateL2Cfg({ vgsOffV: Number.isFinite(v) ? v : undefined });
                    }}
                  />
                </label>
              </div>
              <div className="inline-add-row">
                <label className="inspector-field" style={{ flex: 1 }}>
                  <span>Temp (°C)</span>
                  <input
                    type="number"
                    step="any"
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    value={l2Cfg.tempC ?? ''}
                    onChange={(e) => {
                      const v = Number(e.target.value);
                      updateL2Cfg({ tempC: Number.isFinite(v) ? v : undefined });
                    }}
                  />
                </label>
                <label className="inspector-field" style={{ flex: 1 }}>
                  <span>Parasitic Policy</span>
                  <select
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    data-testid="inspector-l2-parasitic-select"
                    value={l2Cfg.parasiticPolicy ?? 'keep'}
                    onChange={(e) =>
                      updateL2Cfg({ parasiticPolicy: e.target.value as ParasiticPolicy })
                    }
                  >
                    <option value="keep">keep</option>
                    <option value="open">open</option>
                    <option value="short">short</option>
                  </select>
                </label>
              </div>
              <div className="inspector-field">
                <span>Pin Mapping (Schematic → Subckt)</span>
                <div className="inline-add-row">
                  {schematicPins.map((pin, idx) => (
                    <label key={pin} style={{ flex: 1, fontSize: 10 }}>
                      {pin}→
                      <input
                        type="text"
                        className="a3-input a3-input-sm"
                        disabled={readOnly}
                        placeholder={defaultPins[idx] ?? pin}
                        value={pinMap[pin] ?? ''}
                        onChange={(e) =>
                          updateL2Cfg({
                            pinMap: { ...pinMap, [pin]: e.target.value },
                          })
                        }
                      />
                    </label>
                  ))}
                </div>
              </div>
              {onPreviewModelDiff && (
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={onPreviewModelDiff}
                  data-testid="inspector-preview-l2-diff-btn"
                >
                  Preview L1/L2 Diff
                </button>
              )}
            </div>
          );
        })()}
      </div>
    );
  }

  if (selectedInst) {
    const overrides = selectedInst.overrides ?? {};
    const fidelity = selectedInst.fidelity ?? 'L1';
    const isL2 = fidelity === 'L2';

    const setFidelity = (nextFid: FidelityLevel) => {
      onExecuteCommand(
        createUpdateOverridesCommand(selectedInst.instanceId, overrides, nextFid),
      );
    };

    const setOverride = (paramId: string, value: number) => {
      onExecuteCommand(
        createUpdateOverridesCommand(
          selectedInst.instanceId,
          { ...overrides, [paramId]: value },
          fidelity,
        ),
      );
    };

    const removeOverride = (paramId: string) => {
      const next = { ...overrides };
      delete next[paramId];
      onExecuteCommand(
        createUpdateOverridesCommand(selectedInst.instanceId, next, fidelity),
      );
    };

    return (
      <div className="inspector-panel" data-testid="inspector-instance">
        <div className="panel-title">Instance: {selectedInst.instanceId}</div>
        <div className="inspector-kv">
          <span>Target Project</span>
          <code>{selectedInst.targetProjectId}</code>
        </div>
        <div className="inspector-kv">
          <span>Template Path</span>
          <code>{selectedInst.relativePath}</code>
        </div>

        <label className="inspector-field">
          <span>Fidelity</span>
          <select
            className="a3-input"
            value={fidelity}
            disabled={readOnly}
            onChange={(e) => setFidelity(e.target.value as FidelityLevel)}
            data-testid="instance-fidelity-select"
          >
            <option value="L0">L0 (Ideal / Average)</option>
            <option value="L1">L1 (Switching / Cycle-Accurate)</option>
            <option value="L2">L2 (Unavailable - Blocked)</option>
          </select>
        </label>

        {isL2 && (
          <div className="error-banner" data-testid="l2-blocked-warning">
            <code>fidelity.unavailable</code>: L2 is unavailable (no implicit fallback). Run is
            blocked until set to L0 or L1.
          </div>
        )}

        <div className="inspector-section">
          <div className="panel-title">Per-Instance Overrides</div>
          <div className="empty-hint">
            Overrides apply only to this instance; source template on disk is never mutated.
          </div>

          {Object.keys(overrides).length === 0 ? (
            <div className="empty-hint">Using template parameter defaults.</div>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th>Parameter</th>
                  <th>Default</th>
                  <th>Override</th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {Object.entries(overrides).map(([paramId, val]) => {
                  const decl = declaredParams.find((p) => p.parameterId === paramId);
                  return (
                    <tr key={paramId}>
                      <td>
                        <code>{paramId}</code>
                      </td>
                      <td>{decl ? decl.default : 'tpl'}</td>
                      <td>
                        <input
                          type="number"
                          step="any"
                          className="a3-input a3-input-sm"
                          disabled={readOnly}
                          value={val}
                          onChange={(e) => {
                            const next = Number(e.target.value);
                            if (Number.isFinite(next)) setOverride(paramId, next);
                          }}
                        />
                      </td>
                      <td>
                        <button
                          type="button"
                          className="btn btn-xs"
                          disabled={readOnly}
                          onClick={() => removeOverride(paramId)}
                          title="Revert to template default"
                        >
                          Reset
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}

          <div className="inline-add-row">
            <input
              type="text"
              className="a3-input a3-input-sm"
              placeholder="paramId"
              value={newOverrideKey}
              onChange={(e) => setNewOverrideKey(e.target.value)}
            />
            <input
              type="number"
              step="any"
              className="a3-input a3-input-sm"
              value={newOverrideVal}
              onChange={(e) => setNewOverrideVal(e.target.value)}
            />
            <button
              type="button"
              className="btn btn-xs btn-primary"
              disabled={readOnly}
              onClick={() => {
                const k = newOverrideKey.trim();
                const v = Number(newOverrideVal);
                if (k && Number.isFinite(v)) {
                  setOverride(k, v);
                  setNewOverrideKey('');
                }
              }}
            >
              Set
            </button>
          </div>
        </div>

        <div className="inspector-section">
          <button
            type="button"
            className="btn btn-secondary"
            onClick={() => onOpenPeerEditor(selectedInst)}
            data-testid="open-peer-editor-btn"
          >
            Open Peer Editor ({selectedInst.relativePath})
          </button>
        </div>
      </div>
    );
  }

  const pathOverrides = document.pathOverrides ?? [];

  return (
    <div className="inspector-panel" data-testid="inspector-project">
      <div className="panel-title">Project Summary</div>
      <div className="inspector-kv">
        <span>projectId</span>
        <code>{document.projectId}</code>
      </div>
      <div className="inspector-kv">
        <span>kind</span>
        <code>{document.kind}</code>
      </div>
      <div className="inspector-kv">
        <span>ports / instances</span>
        <span>
          {(document.ports ?? []).length} / {(document.instances ?? []).length}
        </span>
      </div>

      <div className="inspector-section">
        <div className="panel-title">Declared Parameters ({declaredParams.length})</div>
        {declaredParams.length === 0 ? (
          <div className="empty-hint">No template parameters declared.</div>
        ) : (
          <table className="data-table">
            <thead>
              <tr>
                <th>ID</th>
                <th>Default</th>
                <th>Range</th>
                <th>Unit</th>
              </tr>
            </thead>
            <tbody>
              {declaredParams.map((p) => (
                <tr key={p.parameterId}>
                  <td>
                    <code>{p.parameterId}</code>
                  </td>
                  <td>{p.default}</td>
                  <td>
                    [{p.min ?? '-∞'}, {p.max ?? '+∞'}]
                  </td>
                  <td>{p.unit}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>

      <div className="inspector-section">
        <div className="panel-title">Path Overrides ({pathOverrides.length})</div>
        <div className="empty-hint">
          Ancestor pathOverrides (e.g. <code>ctrl_pi/inner</code>) override nested descendants
          without editing child template files.
        </div>
        {pathOverrides.map((po, idx) => (
          <div key={`${po.path}-${idx}`} className="path-override-card">
            <div className="path-override-hdr">
              <code>{po.path}</code>
              <span>{po.fidelity ?? 'inherit'}</span>
              <button
                type="button"
                className="btn btn-xs"
                disabled={readOnly}
                onClick={() => {
                  const next = pathOverrides.filter((_, i) => i !== idx);
                  onExecuteCommand(createUpdatePathOverridesCommand(next));
                }}
              >
                Remove
              </button>
            </div>
            <div className="empty-hint">
              {po.overrides ? JSON.stringify(po.overrides) : 'fidelity-only'}
            </div>
          </div>
        ))}

        <div className="inline-add-col">
          <input
            type="text"
            className="a3-input a3-input-sm"
            placeholder="Descendant path (e.g. left)"
            value={newPathStr}
            onChange={(e) => setNewPathStr(e.target.value)}
          />
          <div className="inline-add-row">
            <input
              type="text"
              className="a3-input a3-input-sm"
              placeholder="param"
              value={newPathParam}
              onChange={(e) => setNewPathParam(e.target.value)}
            />
            <input
              type="number"
              step="any"
              className="a3-input a3-input-sm"
              value={newPathVal}
              onChange={(e) => setNewPathVal(e.target.value)}
            />
            <button
              type="button"
              className="btn btn-xs btn-primary"
              disabled={readOnly}
              onClick={() => {
                const p = newPathStr.trim();
                const k = newPathParam.trim();
                const v = Number(newPathVal);
                if (!p || !k || !Number.isFinite(v)) return;
                const existingIdx = pathOverrides.findIndex((item) => item.path === p);
                const next = structuredClone(pathOverrides);
                if (existingIdx >= 0) {
                  next[existingIdx].overrides = {
                    ...(next[existingIdx].overrides ?? {}),
                    [k]: v,
                  };
                } else {
                  next.push({ path: p, overrides: { [k]: v } });
                }
                onExecuteCommand(createUpdatePathOverridesCommand(next));
                setNewPathStr('');
              }}
            >
              Add Override
            </button>
          </div>
        </div>
      </div>

      <div className="empty-hint">
        Select a component or sub-project instance on the canvas to inspect parameters or open its
        peer editor.
      </div>
    </div>
  );
};
