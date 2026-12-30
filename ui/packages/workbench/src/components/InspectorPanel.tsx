import React, { useState } from 'react';
import {
  createUpdateComponentPropsCommand,
  createUpdateOverridesCommand,
  getDefaultL2Pins,
  legacyControllerInterface,
  powerTarget, solvedOutput, solvedOutputs, isWiringV2, updateNodePlacement, resolveNodePlacement,
  isSwitchingDeviceType,
  isNetworkTag,
  type CanvasCommand,
  type ComponentDecl,
  type FidelityLevel,
  type InstanceDecl,
  type L2DeviceConfig,
  type ParasiticPolicy,
  type PathOverrideDecl,
  type SchematicDocument,
} from '@ddea/canvas';
import { componentLabel } from './ComponentLibrary.js';
import { endpointId, isSignalSource } from '../signals.js';
import { ScopeInputs } from './ScopeInputs.js';
import { controllerPwmId } from '../controllerWiring.js';
import { ComponentParameters } from './ComponentParameters.js';
import { changeResistance, initialResistance } from '../resistance.js';
import { referenceChoices, referenceIssue } from '../circuitReferences.js';
import { isCircuitL1 } from '../circuitExperiment.js';
import { isUnifiedControl } from '../controlInspection.js';
import './parameters.css';
import { NetworkTagEditor } from './NetworkTagEditor.js';

export interface InspectorPanelProps {
  document: SchematicDocument;
  selectedIds: readonly string[];
  readOnly?: boolean;
  onExecuteCommand: (command: CanvasCommand) => void;
  onOpenCBlockWizard: (component: ComponentDecl) => void;
  onOpenPeerEditor: (instance: InstanceDecl) => void;
  onPreviewModelDiff?: () => void;
}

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

function ResistanceControls({ doc, part, disabled, execute }: {
  doc: SchematicDocument; part: ComponentDecl; disabled: boolean; execute: (command: CanvasCommand) => void;
}) {
  const resistance = initialResistance(doc, part);
  const [fixed, setFixed] = useState(String(resistance ?? ''));
  const driver = doc.components?.find(c => c.id === part.resistanceSource);
  if (part.type === 'R') return <section className="inspector-section">
    <div className="empty-hint">普通电阻的阻值在仿真中保持不变。切换类型时保留两端接线。</div>
    <div className="toolbar-group">
      <button className="btn" data-testid="resistor-variable" disabled={disabled} onClick={() =>
        execute(changeResistance(part.id, 'variable', 0))}>改为可变电阻</button>
      <button className="btn" data-testid="resistor-step" disabled={disabled || !resistance || resistance <= 0} onClick={() =>
        execute(changeResistance(part.id, 'step', resistance!))}>添加阶跃 · 5 ms 时阻值减半</button>
    </div>
  </section>;
  return <section className="inspector-section">
    <div className="panel-title">阻值输入（Ω）</div>
    {driver ? <><div className="empty-hint">{componentLabel(driver.type)} · {driver.id}　修改将影响该信号连接的所有元件。</div>
      <ComponentParameters component={driver} resistanceDrive endTime={Number(doc.experiment?.endTime)} readOnly={disabled} onExecuteCommand={execute} /></>
      : <div className="empty-hint">请将数值信号源的输出端接到阻值输入端，信号值必须始终大于 0 Ω。</div>}
    <div className="toolbar-group">
      <label>固定阻值（Ω） <input type="number" className="a3-input" data-testid="resistor-fixed-value" value={fixed}
        min="0" step="any" disabled={disabled} onChange={e => setFixed(e.target.value)} /></label>
      <button className="btn" data-testid="resistor-fixed" disabled={disabled || !(Number(fixed) > 0 && Number.isFinite(Number(fixed)))}
        onClick={() => execute(changeResistance(part.id, 'fixed', Number(fixed)))}>改回普通电阻</button>
    </div>
  </section>;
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
    if (isNetworkTag(selectedComp.type)) {
      return <NetworkTagEditor key={JSON.stringify([selectedComp.id, selectedComp.tagName])}
        document={document} part={selectedComp} readOnly={readOnly} execute={onExecuteCommand} />;
    }
    const v2 = isWiringV2(document);
    const label = componentLabel(selectedComp.type);
    const igbt = selectedComp.type === 'IGBT' || selectedComp.type === 'Switch';
    const drivenBy = document.connections?.find(w => endpointId(w.to) === selectedComp.id && w.to.portId === 'drive')?.from;
    const gateSource = v2 ? selectedComp.gate : drivenBy ? endpointId(drivenBy)
      : selectedComp.drive === legacyControllerInterface(document)?.command ? '未连接' : selectedComp.drive;
    const controlsPwm = document.connections?.some(w => endpointId(w.from) === selectedComp.id &&
      ['in', 'duty'].includes(w.to.portId) && document.components?.some(c => c.id === endpointId(w.to) && c.type === 'PWM'));
    const mutual = selectedComp.type === 'Mutual';
    const currentControlled = !v2 && ['CCCS', 'CCVS'].includes(selectedComp.type);
    const reference = referenceIssue(document, selectedComp);
    const available = v2 ? solvedOutputs(selectedComp) : [];
    const output = v2 ? available[0] : isCircuitL1(document) && (selectedComp.type !== 'PWM' || controllerPwmId(document) === selectedComp.id)
      ? solvedOutput(selectedComp) : undefined;
    const placement = resolveNodePlacement(document, 'component', selectedComp.id);
    const wired = output && document.connections?.some(w => endpointId(w.from) === selectedComp.id && (w.from.portId === output.portId || available.some(p => p.portId === w.from.portId)));
    const target = document.components?.find(c => c.id === selectedComp.targetId && powerTarget(c));
    return (
      <div className="inspector-panel component-inspector" data-testid="inspector-component">
        <div className="parameter-heading">
          <strong>{selectedComp.id}</strong>
          <span>{label}</span>
          {label !== selectedComp.type && <code>{selectedComp.type}</code>}
        </div>
        {selectedComp.type === 'Scope' && <ScopeInputs key={selectedComp.id + '/' + selectedComp.inputCount}
          diagram={document} part={selectedComp} disabled={!!readOnly} execute={onExecuteCommand} />}
        {output && <section className="inspector-section">
          <label><input type="checkbox" data-testid="expand-measurements" checked={!!placement.showMeasurements}
            disabled={readOnly || !!wired} onChange={e => {
              const showMeasurements = e.target.checked;
              onExecuteCommand({
                category: 'view', label: showMeasurements ? '展开测量端口' : '收起测量端口',
                apply: doc => updateNodePlacement(doc, 'component', selectedComp.id, { ...placement, showMeasurements }),
                revert: doc => updateNodePlacement(doc, 'component', selectedComp.id, placement),
              });
            }} />展开{available.length > 1 ? available.map(p => p.name).join("、") : `${output.name}（${output.unit}）`}</label>
          <div className="empty-hint">{v2 && selectedComp.type === 'PWM' ? '指令占空比、实际装载值和脉冲状态均可接线。测量输出电压请在正负端并接电压表。'
            : output.portId === 'appliedDuty' ? '按载波周期读取驱动实际使用的占空比。'
            : output.portId === 'current' ? '电流以 p → n 为正。' : '电压取 p 端减 n 端。'}{wired && '断开输出后可收起端口。'}</div>
        </section>}
        {['PowerMeter', 'EnergyMeter'].includes(selectedComp.type) && <section className="inspector-section">
          {v2 && <div className="empty-hint">{selectedComp.type === 'PowerMeter' ? '将电压和电流信号分别接到两个输入端。' : '将功率信号接到输入端进行积分。'}</div>}
          {!v2 && <label className="inspector-kv">被测支路
            <select className="a3-input" data-testid="meter-target" value={target?.id ?? ''} disabled={readOnly}
              onChange={e => onExecuteCommand(createUpdateComponentPropsCommand(selectedComp.id, { targetId: e.target.value }))}>
              <option value="">请选择</option>
              {document.components?.filter(powerTarget).map(c => <option key={c.id} value={c.id}>{c.id} · {componentLabel(c.type)}</option>)}
            </select></label>}
          <label className="inspector-kv">正方向
            <select className="a3-input" data-testid="meter-sign" value={selectedComp.sign === -1 ? -1 : 1} disabled={readOnly}
              onChange={e => onExecuteCommand(createUpdateComponentPropsCommand(selectedComp.id, { sign: Number(e.target.value) }))}>
              <option value={1}>{v2 ? '按输入方向' : '吸收为正'}</option><option value={-1}>{v2 ? '反向' : '输出为正'}</option>
            </select></label>
          <div className="empty-hint">{target && `电压取 ${target.p} − ${target.n}，电流以 ${selectedComp.sign === -1 ? 'n → p' : 'p → n'} 为正。`}
            接通输出后才{selectedComp.type === 'EnergyMeter' ? '按仿真时间积分功率。' : '计算瞬时功率。'}</div>
        </section>}
        {selectedComp.type === 'SystemAnalysis' && <div className="empty-hint">{v2 ? '接入输入功率和负载功率，损耗功率可选。各信号单位均为 W。' : '运行时统计电源输入、输出负载和内部损耗。删除整机分析元件即可停用。'}</div>}
        {(mutual || currentControlled) && <section className="inspector-section">
          <div className="empty-hint">{mutual ? '两电感的正端为同名端。反向耦合可填写负互感。' : '控制电流以所选支路从正端到负端为正。'}</div>
          {(mutual ? ['p', 'n'] : ['controlBranch']).map(key => <label key={key} className="inspector-kv">
            {key === 'p' ? '第一电感' : key === 'n' ? '第二电感' : '控制支路'}
            <select className="a3-input" data-testid={`reference-${key}`} value={String(selectedComp[key] ?? '')}
              disabled={readOnly} onChange={e => onExecuteCommand(createUpdateComponentPropsCommand(selectedComp.id, { [key]: e.target.value }))}>
              <option value="">请选择</option>
              {referenceChoices(document.components ?? [], selectedComp).map(c =>
                <option key={c.id} value={c.id}>{c.id} · {componentLabel(c.type)}</option>)}
            </select></label>)}
          {reference && <div role="alert" className="sev-error">{reference}</div>}
        </section>}
        {isCircuitL1(document) && ['StateSpace', 'VCCS', 'VCVS'].includes(selectedComp.type) &&
          <section className="inspector-section">
            <div>控制电压取左侧上端减下端。上下两端为输出。</div>
            <div>控制节点 {String(selectedComp.controlP || '未连接')} − {String(selectedComp.controlN || '未连接')}</div>
            {selectedComp.type === 'StateSpace' && <div>连续模型　x′ = ax + bu，y = cx + du</div>}
          </section>}
        {!mutual && (['p', 'n', 'gnd', 'drive'] as const).map(key => (selectedComp[key] || (key === 'drive' && (v2 ? selectedComp.gate : drivenBy))) && (
          <div className="inspector-kv" key={key}>
            <span>{igbt ? { p: '集电极 C', n: '发射极 E', gnd: '接地', drive: '栅极 G' }[key]
              : { p: '正端 p', n: '负端 n', gnd: '接地', drive: '驱动' }[key]}</span>
            <code>{key === 'drive' ? gateSource : selectedComp[key]}</code>
          </div>
        ))}
        {selectedComp.clockId && (
          <div className="inspector-kv">
            <span>时钟</span>
            <code>{selectedComp.clockId}</code>
          </div>
        )}

        {!v2 && isCircuitL1(document) &&
          ['R', 'VariableResistor'].includes(selectedComp.type) && <ResistanceControls
            key={JSON.stringify([selectedComp.id, selectedComp.type, initialResistance(document, selectedComp)])}
            doc={document} part={selectedComp} disabled={readOnly} execute={onExecuteCommand} />}
        <ComponentParameters
          component={selectedComp}
          connections={document.connections}
          wiringV2={v2}
          independentControl={document.kind === 'control' && isUnifiedControl(document)}
          taskPeriod={document.clocks?.find(clock => clock.clockId === selectedComp.clockId)?.period}
          legacyCircuit={document.kind === 'circuit' && !!document.experiment && !isCircuitL1(document)}
          synchronous={!v2 && selectedComp.type === 'PWM' && controllerPwmId(document) === selectedComp.id}
          sharedGateVoltage={!v2 && isCircuitL1(document) && selectedComp.type === 'PWM' &&
            document.components?.some(c => c.type === 'PWM' && c.id !== selectedComp.id)}
          resistanceDrive={document.components?.some(c => c.type === 'VariableResistor' && c.resistanceSource === selectedComp.id)}
          fixedDrive={!v2 && controlsPwm && selectedComp.type === 'Constant'}
          dynamicDrive={!v2 && controlsPwm && selectedComp.type !== 'Constant' && isSignalSource(selectedComp.type)}
          endTime={Number(document.experiment?.endTime)}
          readOnly={readOnly}
          onExecuteCommand={onExecuteCommand}
        />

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
          const schematicPins = isDiode ? ['p', 'n'] : ['p', 'drive', 'n'];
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
              <div className="empty-hint">以下参数用于差异检查。运行器件仿真请在「仿真设置」中选择 L2，并指定 P4 器件卡。</div>
              <div className="inspector-kv">
                <span>L1 模型</span>
                <code>{selectedComp.type === 'IGBT'
                  ? selectedComp.modelLevel === 'engineering' ? '工程 IGBT（反向阻断）' : '理想 IGBT（反向阻断）'
                  : selectedComp.model ?? '—'}</code>
              </div>
              <label className="inspector-field">
                <span>L2 模型卡 / SPICE（.json / .lib）</span>
                <input
                  type="text"
                  className="a3-input a3-input-sm"
                  disabled={readOnly}
                  data-testid="inspector-l2-model-input"
                  placeholder={igbt ? '例如：igbt_1200v.model.json' : '例如：sic_mosfet_1200v.model.json'}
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
                  placeholder={selectedComp.type === 'IGBT' ? '例如：IGBT_1200V' : '例如：SIC_MOS_1200V'}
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
                    placeholder={igbt ? '例如：E 或 sw' : '例如：S 或 sw'}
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
                  <span>{igbt ? 'VGE,on' : 'Vgs,on'} (V)</span>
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
                  <span>{igbt ? 'VGE,off' : 'Vgs,off'} (V)</span>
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
          <span>实例保真度（非仿真档位）</span>
          <select
            className="a3-input"
            value={fidelity}
            disabled={readOnly}
            onChange={(e) => setFidelity(e.target.value as FidelityLevel)}
            data-testid="instance-fidelity-select"
          >
            <option value="L0">L0（理想 / 平均模型）</option>
            <option value="L1">L1（开关 / 逐拍精确）</option>
            <option value="L2">L2（不支持整机闭环）</option>
          </select>
        </label>

        {isL2 && (
          <div className="error-banner" data-testid="l2-blocked-warning">
            <code>fidelity.unavailable</code>：此实例不支持 L2 闭环。请恢复 L1，再在「仿真设置」中选择 L2 器件瞬态。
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
                          data-testid="instance-override" data-parameter={paramId}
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
                          data-testid="instance-override-reset" data-parameter={paramId}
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
              data-testid="instance-override-key"
              value={newOverrideKey}
              onChange={(e) => setNewOverrideKey(e.target.value)}
            />
            <input
              type="number"
              step="any"
              className="a3-input a3-input-sm"
              value={newOverrideVal}
              data-testid="instance-override-value"
              onChange={(e) => setNewOverrideVal(e.target.value)}
            />
            <button
              type="button"
              className="btn btn-xs btn-primary"
              data-testid="instance-override-set"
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
          用斜杠分隔各级实例名，可在当前工程覆盖子实例参数，子模板文件保持不变。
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
