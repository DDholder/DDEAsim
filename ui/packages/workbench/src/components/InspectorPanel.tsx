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
    label: '更新路径覆盖',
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
        <div className="panel-title">{document.kind === 'control' ? '控制模块' : '器件'}：{selectedComp.id}</div>
        <div className="inspector-kv">
          <span>类型</span>
          <code>{selectedComp.type}</code>
        </div>
        {(['p', 'n', 'gnd', 'drive'] as const).map(key => selectedComp[key] && (
          <div className="inspector-kv" key={key}>
            <span>{{ p: '正端 p', n: '负端 n', gnd: '接地', drive: '驱动' }[key]}</span>
            <code>{selectedComp[key]}</code>
          </div>
        ))}
        {selectedComp.clockId && (
          <div className="inspector-kv">
            <span>时钟</span>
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
              data-parameter={key}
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
            <span>分子系数 num（逗号分隔）</span>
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
            <span>分母系数 den（逗号分隔）</span>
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
            <div className="panel-title">C-Block 端口表</div>
            <div className="inspector-kv">
              <span>块名称 (blockName)</span>
              <code>{selectedComp.cblock?.blockName ?? selectedComp.id}</code>
            </div>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => onOpenCBlockWizard(selectedComp)}
              data-testid="open-cblock-wizard-btn"
            >
              打开 C-Block 头文件与差异向导…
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
              <div className="panel-title">L1 / L2 器件模型绑定</div>
              <div className="inspector-kv">
                <span>L1 模型</span>
                <code>{selectedComp.model ?? '—'}</code>
              </div>
              <label className="inspector-field">
                <span>L2 模型卡 / SPICE（.json / .lib）</span>
                <input
                  type="text"
                  className="a3-input a3-input-sm"
                  disabled={readOnly}
                  data-testid="inspector-l2-model-input"
                  placeholder="例如：sic_mosfet_1200v.model.json"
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
                <span>子电路名称 (Subckt)</span>
                <input
                  type="text"
                  className="a3-input a3-input-sm"
                  disabled={readOnly}
                  data-testid="inspector-l2-subckt-input"
                  placeholder="例如：SIC_MOS_1200V"
                  value={l2Cfg.subckt ?? ''}
                  onChange={(e) => updateL2Cfg({ subckt: e.target.value })}
                />
              </label>
              {!isDiode && (
                <label className="inspector-field">
                  <span>驱动参考端 (driveRef)</span>
                  <input
                    type="text"
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    data-testid="inspector-l2-driveref-input"
                    placeholder="例如：S 或 sw"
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
                  <span>温度 (°C)</span>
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
                  <span>寄生参数策略</span>
                  <select
                    className="a3-input a3-input-sm"
                    disabled={readOnly}
                    data-testid="inspector-l2-parasitic-select"
                    value={l2Cfg.parasiticPolicy ?? 'keep'}
                    onChange={(e) =>
                      updateL2Cfg({ parasiticPolicy: e.target.value as ParasiticPolicy })
                    }
                  >
                    <option value="keep">保留 (keep)</option>
                    <option value="open">开路 (open)</option>
                    <option value="short">短路 (short)</option>
                  </select>
                </label>
              </div>
              <div className="inspector-field">
                <span>引脚映射（原理图 → 子电路）</span>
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
                  预览 L1/L2 差异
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
        <div className="panel-title">子工程实例：{selectedInst.instanceId}</div>
        <div className="inspector-kv">
          <span>目标工程</span>
          <code>{selectedInst.targetProjectId}</code>
        </div>
        <div className="inspector-kv">
          <span>模板路径</span>
          <code>{selectedInst.relativePath}</code>
        </div>

        <label className="inspector-field">
          <span>保真度</span>
          <select
            className="a3-input"
            value={fidelity}
            disabled={readOnly}
            onChange={(e) => setFidelity(e.target.value as FidelityLevel)}
            data-testid="instance-fidelity-select"
          >
            <option value="L0">L0（理想 / 平均模型）</option>
            <option value="L1">L1（开关 / 逐拍精确）</option>
            <option value="L2">L2（不可用 - 已阻断）</option>
          </select>
        </label>

        {isL2 && (
          <div className="error-banner" data-testid="l2-blocked-warning">
            <code>fidelity.unavailable</code>：L2 暂不可用（不执行隐式回退）。请切换至 L0 或 L1 后再运行。
          </div>
        )}

        <div className="inspector-section">
          <div className="panel-title">实例级参数覆盖</div>
          <div className="empty-hint">
            参数覆盖仅作用于当前实例，绝不会修改磁盘上的源模板文件。
          </div>

          {Object.keys(overrides).length === 0 ? (
            <div className="empty-hint">当前使用模板默认参数。</div>
          ) : (
            <table className="data-table">
              <thead>
                <tr>
                  <th>参数</th>
                  <th>默认值</th>
                  <th>覆盖值</th>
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
                      <td>{decl ? decl.default : '模板'}</td>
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
                          title="恢复模板默认值"
                        >
                          重置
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
              placeholder="参数名"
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
              设置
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
            打开关联工程 ({selectedInst.relativePath})
          </button>
        </div>
      </div>
    );
  }

  const pathOverrides = document.pathOverrides ?? [];

  return (
    <div className="inspector-panel" data-testid="inspector-project">
      <div className="panel-title">工程摘要</div>
      <div className="inspector-kv">
        <span>工程 ID</span>
        <code>{document.projectId}</code>
      </div>
      <div className="inspector-kv">
        <span>领域类型</span>
          <code>{document.kind === 'control' ? '控制算法' : '电路'}</code>
      </div>
      <div className="inspector-kv">
        <span>端口 / 实例数</span>
        <span>
          {(document.ports ?? []).length} / {(document.instances ?? []).length}
        </span>
      </div>

      <div className="inspector-section">
        <div className="panel-title">已声明参数 ({declaredParams.length})</div>
        {declaredParams.length === 0 ? (
          <div className="empty-hint">未声明模板参数。</div>
        ) : (
          <table className="data-table">
            <thead>
              <tr>
                <th>参数 ID</th>
                <th>默认值</th>
                <th>范围</th>
                <th>单位</th>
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
        <div className="panel-title">路径覆盖 ({pathOverrides.length})</div>
        <div className="empty-hint">
          祖先级路径覆盖（例如 <code>ctrl_pi/inner</code>）可在不修改子模板文件的前提下覆写深层后代参数。
        </div>
        {pathOverrides.map((po, idx) => (
          <div key={`${po.path}-${idx}`} className="path-override-card">
            <div className="path-override-hdr">
              <code>{po.path}</code>
              <span>{po.fidelity ?? '继承'}</span>
              <button
                type="button"
                className="btn btn-xs"
                disabled={readOnly}
                onClick={() => {
                  const next = pathOverrides.filter((_, i) => i !== idx);
                  onExecuteCommand(createUpdatePathOverridesCommand(next));
                }}
              >
                移除
              </button>
            </div>
            <div className="empty-hint">
              {po.overrides ? JSON.stringify(po.overrides) : '仅覆盖保真度'}
            </div>
          </div>
        ))}

        <div className="inline-add-col">
          <input
            type="text"
            className="a3-input a3-input-sm"
            placeholder="后代实例路径（例如 left）"
            value={newPathStr}
            onChange={(e) => setNewPathStr(e.target.value)}
          />
          <div className="inline-add-row">
            <input
              type="text"
              className="a3-input a3-input-sm"
              placeholder="参数名"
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
              添加覆盖
            </button>
          </div>
        </div>
      </div>

      <div className="empty-hint">
        单击元件查看参数，双击子工程在当前窗口打开。
      </div>
    </div>
  );
};
