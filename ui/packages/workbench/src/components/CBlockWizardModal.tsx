import React, { useEffect, useMemo, useState } from 'react';
import { CBlockInputs, legacyInput, prepareDebugInput, type DebugInput, type InputDraft } from './CBlockInputs.js';
import { CBlockComparison, type CBlockResult } from './CBlockComparison.js';
import type { ControlRecord } from '../cblockVectors.js';
import type { CBlockSpec, ComponentDecl, PortDtype } from '@ddea/canvas';
import {
  toCBlockHeaderSpec,
  type CBlockBuildConfig,
  type CBlockBuildResult,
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
  trustGranted?: boolean;
  buildResult?: CBlockBuildResult | null;
  activeJobRunId?: string | null;
  activeJobStatus?: string;
  activeDiagnostics?: DiagnosticItem[];
  controlRecord?: ControlRecord;
  result?: CBlockResult;
  onGenerateHeader: (spec: CBlockHeaderSpec) => void;
  onGenerateStrictHeader?: (spec: CBlockHeaderSpec & { reentrant: boolean }) => void;
  onImportHeader: (portTable: CBlockHeaderSpec, headerText?: string) => void;
  onConfirmApply: (spec: CBlockSpec) => void;
  onGrantTrust?: () => void;
  onCompileCBlock?: (config: CBlockBuildConfig) => void;
  onDebugRunCBlock?: (params: DebugInput & {
    config: CBlockBuildConfig;
    breakpoints?: number[];
    pauseForDebugger?: boolean;
  }) => void;
  onForceStop?: () => void;
  onClose: () => void;
}

type SectionKey = 'params' | 'inputs' | 'outputs' | 'state';

const SECTION_LABELS: Record<SectionKey, string> = {
  params: '参数 (params)',
  inputs: '输入 (inputs)',
  outputs: '输出 (outputs)',
  state: '状态 (state)',
};

const DTYPES: PortDtype[] = ['double', 'float', 'int32_t', 'uint8_t', 'bool'];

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

function splitCsvList(text: string): string[] {
  return text
    .split(',')
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

function initialBuildConfig(comp: ComponentDecl | null): CBlockBuildConfig {
  const rec = (comp ?? {}) as Record<string, unknown>;
  const sources = comp?.cblock?.sources ?? (Array.isArray(rec.sources) ? (rec.sources as string[]) : []);
  const includeDirs = Array.isArray(rec.includeDirs) ? (rec.includeDirs as string[]) : [];
  const defines = Array.isArray(rec.defines) ? (rec.defines as string[]) : [];
  const extraOptions = Array.isArray(rec.options)
    ? (rec.options as string[])
    : Array.isArray(rec.extraOptions)
      ? (rec.extraOptions as string[])
      : [];
  return {
    sources,
    includeDirs,
    defines,
    extraOptions,
    toolchain: 'auto',
    profile: 'debug',
  };
}

export const CBlockWizardModal: React.FC<CBlockWizardModalProps> = ({
  open,
  component,
  generatedHeader,
  pendingDiff,
  diagnostics,
  trustGranted = false,
  buildResult = null,
  activeJobRunId = null,
  activeJobStatus = 'idle',
  activeDiagnostics,
  controlRecord,
  result,
  onGenerateHeader,
  onGenerateStrictHeader,
  onImportHeader,
  onConfirmApply,
  onGrantTrust,
  onCompileCBlock,
  onDebugRunCBlock,
  onForceStop,
  onClose,
}) => {
  const [spec, setSpec] = useState<CBlockHeaderSpec>(() => initialSpecFromComponent(component));
  const [headerInput, setHeaderInput] = useState<string>(generatedHeader);
  const [sourcesText, setSourcesText] = useState<string>('');
  const [includeDirsText, setIncludeDirsText] = useState<string>('');
  const [definesText, setDefinesText] = useState<string>('');
  const [extraOptionsText, setExtraOptionsText] = useState<string>('');
  const [profile, setProfile] = useState<'debug' | 'release'>('debug');
  const [toolchain, setToolchain] = useState<'auto' | 'clang' | 'msvc'>('auto');
  const [breakpointsText, setBreakpointsText] = useState<string>('');
  const [pauseForDebugger, setPauseForDebugger] = useState<boolean>(false);
  const [input, setInput] = useState<InputDraft>(legacyInput);
  const [reentrant, setReentrant] = useState(component?.cblock?.reentrant === true);
  const prepared = useMemo(() => prepareDebugInput(input, component?.cblock, controlRecord), [input, component, controlRecord]);
  const running = ['accepted', 'running', 'paused'].includes(activeJobStatus);

  useEffect(() => {
    if (open) {
      setSpec(initialSpecFromComponent(component));
      setReentrant(component?.cblock?.reentrant === true);
      setInput(legacyInput);
      const cfg = initialBuildConfig(component);
      setSourcesText(cfg.sources.join(', '));
      setIncludeDirsText(cfg.includeDirs.join(', '));
      setDefinesText(cfg.defines.join(', '));
      setExtraOptionsText(cfg.extraOptions.join(', '));
      setProfile(cfg.profile);
      setToolchain(cfg.toolchain);
    }
  }, [open, component?.id]);

  const buildConfig: CBlockBuildConfig = {
    sources: splitCsvList(sourcesText),
    includeDirs: splitCsvList(includeDirsText),
    defines: splitCsvList(definesText),
    extraOptions: splitCsvList(extraOptionsText),
    toolchain,
    profile,
  };

  const parseBreakpoints = (): number[] | undefined => {
    const arr = splitCsvList(breakpointsText)
      .map((s) => Number(s))
      .filter((n) => Number.isFinite(n) && n > 0)
      .map((n) => Math.floor(n));
    return arr.length > 0 ? arr : undefined;
  };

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
      ...component.cblock,
      ...((reentrant || component.cblock?.reentrant !== undefined) && { reentrant }),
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
  const changed = reentrant !== (component.cblock?.reentrant === true) ||
    JSON.stringify(spec) !== JSON.stringify(initialSpecFromComponent(component)) || diffHasChanges;
  const canDebug = !running && !!prepared.value && (input.mode === 'samples' || (trustGranted && !changed));

  return (
    <div className="a3-modal-backdrop" role="dialog" aria-modal="true" data-testid="cblock-wizard-modal">
      <div className="a3-modal-card a3-modal-xl">
        <div className="a3-modal-header">
          <div>
            <strong>C-Block 头文件与端口差异向导</strong>
            <span className="badge badge-mode">{component.id}</span>
          </div>
          <button type="button" className="btn btn-xs" onClick={onClose}>
            关闭
          </button>
        </div>

        <div className="a3-modal-body cblock-wizard-grid">
          <div className="cblock-left-col">
            <label className="inspector-field">
              <span>块名称 blockName（C99 标识符）</span>
              <input
                type="text"
                className="a3-input"
                value={spec.blockName}
                onChange={(e) => setSpec((p) => ({ ...p, blockName: e.target.value }))}
              />
            </label>

            <label><input type="checkbox" data-testid="cblock-reentrant" checked={reentrant}
              onChange={e => setReentrant(e.target.checked)} /> 组件可重入，允许独立多实例</label>
            {(['params', 'inputs', 'outputs', 'state'] as SectionKey[]).map((sec) => (
              <div key={sec} className="cblock-section-box">
                <div className="panel-title-row">
                  <span className="panel-title">
                    {SECTION_LABELS[sec]} ({spec[sec].length})
                  </span>
                  <button type="button" className="btn btn-xs" onClick={() => addField(sec)}>
                    + 添加
                  </button>
                </div>
                {spec[sec].map((f, idx) => (
                  <div key={`${sec}-${idx}`} className="cblock-field-row">
                    <input
                      type="text"
                      className="a3-input a3-input-sm"
                      value={f.id}
                      onChange={(e) => updateField(sec, idx, { id: e.target.value })}
                      aria-label={`${SECTION_LABELS[sec]} 字段名`}
                    />
                    <select
                      className="a3-input a3-input-sm"
                      value={f.dtype}
                      onChange={(e) => updateField(sec, idx, { dtype: e.target.value as PortDtype })}
                      aria-label={`${SECTION_LABELS[sec]} 数据类型`}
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
                      aria-label={`${SECTION_LABELS[sec]} 数组位宽`}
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
              <span className="panel-title">C99 头文件 (.h)</span>
              <div className="toolbar-group">
                <button
                  type="button"
                  className="btn btn-xs"
                  onClick={() => onGenerateHeader(spec)}
                  data-testid="cblock-generate-btn"
                >
                  生成 C99 头文件
                </button>
                {onGenerateStrictHeader && <button type="button" className="btn btn-xs" data-testid="cblock-vector-header"
                  onClick={() => onGenerateStrictHeader({ ...spec, reentrant })}>生成多端口 ABI 头文件</button>}
                <button
                  type="button"
                  className="btn btn-xs btn-primary"
                  onClick={() => onImportHeader(spec, resolveImportHeaderText(headerInput))}
                  data-testid="cblock-import-diff-btn"
                >
                  导入并比对 .h
                </button>
              </div>
            </div>

            <textarea
              className="cblock-header-textarea"
              data-testid="cblock-header-text"
              value={headerInput}
              onChange={(e) => setHeaderInput(e.target.value)}
              placeholder="点击“生成 C99 头文件”或在此粘贴外部 .h 声明…"
              spellCheck={false}
            />

            {diagnostics.length > 0 && (
              <div className="error-banner">
                <ul className="diag-list">
                  {diagnostics.map((d, i) => (
                    <li key={i}>
                      <code>{d.code ?? 'cblock'}</code>
                      {d.line ? `（第 ${d.line} 行）` : ''}：{d.message}
                    </li>
                  ))}
                </ul>
              </div>
            )}

            {pendingDiff && (
              <div className="cblock-diff-box" data-testid="cblock-diff-result">
                <div className="panel-title">
                  头文件差异摘要（{diffHasChanges ? '待确认变更' : '已同步'}）
                </div>
                <div className="diff-pill-row">
                  <span className="badge badge-complete">新增：{pendingDiff.added.length}</span>
                  <span className="badge badge-error">删除：{pendingDiff.removed.length}</span>
                  <span className="badge badge-incomplete">
                    类型变更：{pendingDiff.typeChanged.length}
                  </span>
                  <span className="badge badge-incomplete">
                    位宽变更：{pendingDiff.widthChanged.length}
                  </span>
                  <span className="badge badge-mode">
                    未变更：{pendingDiff.unchanged.length}
                  </span>
                </div>
                {(pendingDiff.added.length > 0 ||
                  pendingDiff.removed.length > 0 ||
                  pendingDiff.typeChanged.length > 0 ||
                  pendingDiff.widthChanged.length > 0) && (
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>变更</th>
                        <th>分区</th>
                        <th>字段</th>
                        <th>详情</th>
                      </tr>
                    </thead>
                    <tbody>
                      {pendingDiff.added.map((e, i) => (
                        <tr key={`add-${i}`}>
                          <td className="sev-info">+ 新增</td>
                          <td>{e.section}</td>
                          <td>{e.id}</td>
                          <td>
                            {e.dtype}[{e.width}]
                          </td>
                        </tr>
                      ))}
                      {pendingDiff.removed.map((e, i) => (
                        <tr key={`rem-${i}`}>
                          <td className="sev-error">- 删除</td>
                          <td>{e.section}</td>
                          <td>{e.id}</td>
                          <td>
                            {e.dtype}[{e.width}]
                          </td>
                        </tr>
                      ))}
                      {pendingDiff.typeChanged.map((e, i) => (
                        <tr key={`typ-${i}`}>
                          <td className="sev-warning">~ 类型</td>
                          <td>{e.section}</td>
                          <td>{e.id}</td>
                          <td>
                            {e.oldDtype} → {e.newDtype}
                          </td>
                        </tr>
                      ))}
                      {pendingDiff.widthChanged.map((e, i) => (
                        <tr key={`wid-${i}`}>
                          <td className="sev-warning">~ 位宽</td>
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

            {/* Stage A4 Controlled C-Block Build & Symbolic Debug */}
            <div className="cblock-diff-box" data-testid="cblock-build-debug-box">
              <div className="panel-title-row">
                <span className="panel-title">受控编译与符号调试</span>
                <span
                  className={`badge ${trustGranted ? 'badge-complete' : 'badge-incomplete'}`}
                  data-testid="cblock-trust-badge"
                >
                  {trustGranted ? '已授信（原生）' : 'trust.denied · 只读'}
                </span>
              </div>

              {!trustGranted && (
                <div className="trust-banner" data-testid="cblock-trust-guard">
                  <span>
                    未显式授予原生信任前，禁止执行 C-Block 原生编译与符号调试运行。
                  </span>
                  {onGrantTrust && (
                    <button
                      type="button"
                      className="btn btn-xs btn-primary"
                      onClick={onGrantTrust}
                      data-testid="cblock-grant-trust-btn"
                    >
                      授予原生信任
                    </button>
                  )}
                </div>
              )}

              <div className="a4-form-grid">
                <label className="tuning-ctl">
                  <span>构建配置</span>
                  <select
                    className="a3-input a3-input-sm"
                    value={profile}
                    onChange={(e) => setProfile(e.target.value as 'debug' | 'release')}
                    data-testid="cblock-profile-select"
                  >
                    <option value="debug">debug（-O0 -g / 含符号）</option>
                    <option value="release">release（-O2）</option>
                  </select>
                </label>
                <label className="tuning-ctl">
                  <span>工具链</span>
                  <select
                    className="a3-input a3-input-sm"
                    value={toolchain}
                    onChange={(e) => setToolchain(e.target.value as 'auto' | 'clang' | 'msvc')}
                    data-testid="cblock-toolchain-select"
                  >
                    <option value="auto">自动探测 (auto)</option>
                    <option value="clang">clang / lld</option>
                    <option value="msvc">msvc</option>
                  </select>
                </label>
                <label className="tuning-ctl">
                  <span>源文件（逗号分隔相对路径）</span>
                  <input
                    type="text"
                    className="a3-input a3-input-sm"
                    placeholder="src/ctrl.c"
                    value={sourcesText}
                    onChange={(e) => setSourcesText(e.target.value)}
                    data-testid="cblock-sources-input"
                  />
                </label>
                <label className="tuning-ctl">
                  <span>头文件目录</span>
                  <input
                    type="text"
                    className="a3-input a3-input-sm"
                    placeholder="include"
                    value={includeDirsText}
                    onChange={(e) => setIncludeDirsText(e.target.value)}
                  />
                </label>
                <label className="tuning-ctl">
                  <span>宏定义</span>
                  <input
                    type="text"
                    className="a3-input a3-input-sm"
                    placeholder="GAIN=2"
                    value={definesText}
                    onChange={(e) => setDefinesText(e.target.value)}
                  />
                </label>
                <label className="tuning-ctl">
                  <span>允许的编译选项</span>
                  <input
                    type="text"
                    className="a3-input a3-input-sm"
                    placeholder="-std=c11, -Wall"
                    value={extraOptionsText}
                    onChange={(e) => setExtraOptionsText(e.target.value)}
                  />
                </label>
                <label className="tuning-ctl">
                  <span>调试断点（拍数）</span>
                  <input
                    type="text"
                    className="a3-input a3-input-sm"
                    placeholder="例如：5, 25"
                    value={breakpointsText}
                    onChange={(e) => setBreakpointsText(e.target.value)}
                    data-testid="cblock-breakpoints-input"
                  />
                </label>
                <label
                  className="tuning-ctl"
                  style={{ flexDirection: 'row', alignItems: 'center', gap: 6, alignSelf: 'end' }}
                >
                  <input
                    type="checkbox"
                    checked={pauseForDebugger}
                    onChange={(e) => setPauseForDebugger(e.target.checked)}
                    data-testid="cblock-pause-debugger-checkbox"
                  />
                  <span>暂停以等待 LLDB / 调试器附加</span>
                </label>
              </div>

              {onDebugRunCBlock && <CBlockInputs draft={input} update={setInput} component={component}
                record={controlRecord} locked={!trustGranted || running} prepared={prepared} />}
              {changed && input.mode !== 'samples' && <p className="sev-error">声明已变化。请确认并保存端口，重新授权后调试。</p>}
              <div className="toolbar-group">
                {onCompileCBlock && (
                  <button
                    type="button"
                    className="btn btn-secondary"
                    disabled={running}
                    onClick={() => onCompileCBlock(buildConfig)}
                    data-testid="cblock-compile-btn"
                  >
                    编译 C-Block ({profile})
                  </button>
                )}
                {onDebugRunCBlock && (
                  <button
                    type="button"
                    className="btn btn-primary"
                    disabled={!canDebug}
                    onClick={() => canDebug && prepared.value &&
                      onDebugRunCBlock({
                        ...prepared.value,
                        config: buildConfig,
                        breakpoints: parseBreakpoints(),
                        pauseForDebugger,
                      })
                    }
                    data-testid="cblock-debug-run-btn"
                  >
                    启动符号调试运行
                  </button>
                )}
                {onForceStop &&
                  activeJobRunId &&
                  (activeJobStatus === 'accepted' ||
                    activeJobStatus === 'running' ||
                    activeJobStatus === 'paused') && (
                    <button
                      type="button"
                      className="btn btn-danger"
                      onClick={onForceStop}
                      data-testid="cblock-force-stop-btn"
                    >
                      强制停止 ({activeJobRunId})
                    </button>
                  )}
              </div>

              {activeDiagnostics?.map((d, i) => <div key={i} role="alert" className="sev-error" data-testid="cblock-run-error">
                {d.code} · {d.message} {d.suggestion ?? ''}
              </div>)}
              {result && <CBlockComparison result={result} key={result.meta.runId} />}
              {buildResult && (
                <div className="a3-card" data-testid="cblock-build-result">
                  <div className="inspector-kv">
                    <span>构建状态</span>
                    <span className={`badge ${buildResult.ok ? 'badge-complete' : 'badge-error'}`}>
                      {buildResult.ok ? '成功' : '失败'} · {buildResult.profile} ·{' '}
                      {buildResult.toolchain}
                    </span>
                  </div>
                  <div className="inspector-kv">
                    <span>工作进程 PID / 符号</span>
                    <code>
                      pid={buildResult.workerPid ?? '—'} ·{' '}
                      {buildResult.hasDebugSymbols ? '含调试符号' : '无调试符号'}
                    </code>
                  </div>
                  {buildResult.dllPath && (
                    <div className="inspector-kv">
                      <span>动态库 (DLL)</span>
                      <code>{buildResult.dllPath}</code>
                    </div>
                  )}
                  {buildResult.symbolPath && (
                    <div className="inspector-kv">
                      <span>符号路径 (.pdb/.dll)</span>
                      <code>{buildResult.symbolPath}</code>
                    </div>
                  )}
                  {buildResult.diagnostics.length > 0 && (
                    <ul className="diag-list">
                      {buildResult.diagnostics.map((d, i) => (
                        <li key={i}>
                          <code>{d.code ?? 'cblock.build'}</code>：{d.message}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              )}
            </div>
          </div>
        </div>

        <div className="a3-modal-footer">
          <button type="button" className="btn" onClick={onClose}>
            取消（丢弃差异）
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={handleConfirm}
            data-testid="cblock-confirm-apply-btn"
          >
            确认并应用端口至 {component.id}
          </button>
        </div>
      </div>
    </div>
  );
};
