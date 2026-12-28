import { useState, type ReactNode } from 'react';
import { COMPONENT_DRAG_TYPE } from '@ddea/canvas';
import { componentLabel, filterCatalog, type CatalogType } from '../componentCatalog.js';
import { capabilityDescription, controlCapability } from '../controlInspection.js';
import './library.css';

export { componentLabel };

interface ComponentLibraryProps {
  kind: 'circuit' | 'control';
  activeType: string | null;
  onSelect: (type: string) => void;
  disabled?: boolean;
  wiringV2?: boolean;
}

function block(text: string) {
  return <>
    <path d="M2 14h5m30 0h5M7 3h30v22H7z" />
    <text x="22" y="18" textAnchor="middle" fill="currentColor" stroke="none" fontSize="11" fontWeight="600">{text}</text>
  </>;
}

const tagHints: Partial<Record<CatalogType, string>> = {
  Goto: '将信号源接到发送端，双击设置标签。同层的同名接收端共享这个信号。',
  From: '双击选择同层发送端的标签，将右侧输出接到示波器或信号输入。',
  NetLabel: '接入电气导线或端子。双击设为同名即可接通同层节点。',
  NetPort: '将电气端子引出到上一级子电路实例。双击设置端口名称。',
  SignalInput: '从上一级接收信号。保存为控制模板后，实例左侧显示对应输入。',
  SignalOutput: '向上一级发送信号。保存为控制模板后，实例右侧显示对应输出。',
  ControlledVoltage: '信号输入以 V 为单位，正负端接电气网络。',
  ControlledCurrent: '信号输入以 A 为单位，正电流从正端流向负端。',
};

const symbols: Record<CatalogType, ReactNode> = {
  Goto: <path d="M2 14h7M9 5h24l8 9-8 9H9zM15 14h16m-5-5 5 5-5 5" />,
  From: <path d="M35 14h7M3 5h32v18H3l8-9zM15 14h15m-5-5 5 5-5 5" />,
  NetLabel: <path d="M2 14h8l8-9h22v18H18l-8-9m11-3h14m-14 6h9" />,
  NetPort: <path d="M2 14h8l8-9h15l8 9-8 9H18l-8-9m11 0h9m-4-4 4 4-4 4" />,
  SignalInput: block('输入'),
  SignalOutput: block('输出'),
  PowerMeter: block('W'),
  EnergyMeter: block('J'),
  SystemAnalysis: <><rect x="5" y="3" width="34" height="22" rx="2" /><path d="M10 19h24M13 16v-3m6 3V8m6 8v-5m6 5V7" /></>,
  Scope: <><rect x="7" y="2" width="33" height="24" rx="3" /><path d="M2 6h5M2 11h5M2 17h5M2 22h5M11 15h5l4-8 5 14 4-8h7" /></>,
  PWM: <path d="M2 22h3V6h4v16h6V6h8v16h5V6h12v16h2" />,
  Constant: <path d="M4 23h36M6 23V4m1 6h31" />,
  Step: <path d="M3 22h15V6h23" />,
  Ramp: <path d="M3 23h9L39 5" />,
  SineWave: <path d="M2 14C8 1 16 1 22 14s14 13 20 0" />,
  PulseGenerator: <path d="M2 22h5V6h9v16h11V6h9v16h6" />,
  TriangleWave: <path d="M2 14 7 5l10 18L27 5l10 18 5-9" />,
  Sawtooth: <path d="M2 22 19 5v17L36 5v17l6-6" />,
  Clock: <><circle cx="22" cy="14" r="11" /><path d="M22 7v7l6 3" /></>,
  R: <path d="M2 14h6l3-6 5 12 6-12 6 12 5-12 3 6h6" />,
  VariableResistor: <path d="M2 14h6l3-6 5 12 6-12 6 12 5-12 3 6h6M10 26L34 2m-8 1 8-1-1 8" />,
  L: <path d="M2 16h4a4 5 0 0 1 8 0 4 5 0 0 1 8 0 4 5 0 0 1 8 0 4 5 0 0 1 8 0h4" />,
  Mutual: <><path d="M5 10h5a4 5 0 0 1 8 0 4 5 0 0 1 8 0 4 5 0 0 1 8 0h5M5 18h5a4 5 0 0 0 8 0 4 5 0 0 0 8 0 4 5 0 0 0 8 0h5M10 14h24" /><circle cx="7" cy="5" r="1" /><circle cx="7" cy="23" r="1" /></>,
  CCCS: block('I→I'),
  CCVS: block('I→V'),
  C: <path d="M2 14h17m0-9v18m6-18v18m0-9h17" />,
  Ground: <path d="M22 2v13m-12 0h24m-20 5h16m-12 5h8" />,
  Voltage: <><circle cx="22" cy="14" r="10" /><path d="M22 1v3m0 20v3m-3-17h6m-3-3v6m-3 5h6" /></>,
  Current: <><circle cx="22" cy="14" r="10" /><path d="M22 1v3m0 20v3m0-7V8m-4 5 4-5 4 5" /></>,
  VCVS: <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2m-3-16h6m-3-3v6m-3 4h6M2 14h8" />,
  VCCS: <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2m0-6V9m-3 4 3-4 3 4M2 14h8" />,
  ControlledSource: <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2M2 14h8m-4-4 4 4-4 4m10-1 12-6" />,
  ControlledVoltage: <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2M1 14h8m-4-4 4 4-4 4M19 11h6m-3-3v6m-3 4h6" />,
  ControlledCurrent: <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2M1 14h8m-4-4 4 4-4 4M22 8v12m-4-5 4 5 4-5" />,
  IGBT: <path d="M3 14h11m0-8v16m4-17v18m0-12 12-6V1m-12 16 12 6v4m-6-4 6 0-3-5" />,
  Switch: <><path d="M2 16h9m4-1L31 5m2 11h9" /><circle cx="13" cy="16" r="2" /><circle cx="31" cy="16" r="2" /></>,
  Diode: <path d="M2 14h13m0-9 14 9-14 9zm14 0V5m0 9h13" />,
  MOSFET: <path d="M4 14h11m0-8v16m4-18v5m0 3v4m0 3v5m0-17h11V1m-11 20h11v6M19 14h11v7m-6-10-5 3 5 3" />,
  MeasurementProbe: <><rect x="8" y="3" width="28" height="22" rx="2" /><path d="M2 9h6M2 19h6M36 14h6M12 9h5m-2.5-2.5v5M12 19h5M21 9l4 10 4-10" /></>,
  Ammeter: <><rect x="8" y="5" width="28" height="21" rx="2" /><path d="M2 15h6M36 15h6M22 1v4M11 15h4m-2-2v4M29 15h4M18 21l4-11 4 11m-6-4h4" /></>,
  Gain: <path d="M2 14h8m0-11 25 11-25 11zm25 0h7M16 10v8m5-8-5 4 5 4" />,
  Sum: <><circle cx="22" cy="14" r="11" /><path d="M3 8h10M3 20h10m20-6h8M16 14h12m-6-6v12" /></>,
  Saturation: <path d="M4 22h10L30 6h10" />,
  Comparator: <path d="M2 8h8M2 20h8M10 2l26 12-26 12zm26 0h6M14 9h6m-3-3v6m-3 7h6" />,
  PI: block('PI'),
  PID: block('PID'),
  TransferFn: block('G(s)'),
  StateSpace: block('A B'),
  BuckAveragePlant: <path d="M2 13h3l9-7m0 7h2a3 4 0 0 1 6 0 3 4 0 0 1 6 0h14m-8 0v5m-5 0h10m-10 4h10m-5 0v4" />,
  CBlock: block('{ C }'),
  UnitDelay: block('z⁻¹'),
  Hold: <path d="M2 23h10v-6h10v-6h10V5h10" />,
  ADC: block('ADC'),
  ClockSource: <path d="M2 21h7V7h8v14h8V7h8v14h9M5 11l4-4 4 4m8 0 4-4 4 4" />,
  ISR: block('ISR'),
};

export function filterLibrary(kind: ComponentLibraryProps['kind'], query: string, wiringV2 = false) {
  return filterCatalog(kind, query, wiringV2).map(({ title, items }) => ({
    title,
    items: items.map(item => ({ ...item, symbol: symbols[item.type] })),
  }));
}

export function ComponentLibrary(props: ComponentLibraryProps) {
  // 切换到另一种图时清空搜索、折叠和滚动状态。
  return <LibraryPanel key={props.kind} {...props} />;
}

function LibraryPanel({ kind, activeType, onSelect, disabled, wiringV2 }: ComponentLibraryProps) {
  const [query, setQuery] = useState('');
  const groups = filterLibrary(kind, query, wiringV2);
  const title = kind === 'circuit' ? '电路元件库' : '控制算法模块';
  return (
    <section className="component-library" data-testid="component-library" aria-label={title}>
      <label className="library-search">
        <svg width="16" height="16" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <circle cx="7" cy="7" r="5" /><path d="m11 11 4 4" />
        </svg>
        <input type="search" data-testid="library-search" value={query} onChange={e => setQuery(e.currentTarget.value)}
          placeholder="搜索元件名称或类型" aria-label={`搜索${title}`} />
      </label>
      <div className="library-hint" role="status">
        {disabled ? '当前只读，无法放置元件。' : activeType ? `点击画布放置：${componentLabel(activeType)}` : '拖到画布，或选中后点击放置。'}
      </div>
      <div className="library-ports" aria-label="端口图例">
        <span title="阶跃、常量、斜坡等信号，以及 PWM 输入"><i />数值</span>
        <span title="电压源、PWM 正负端和 IGBT 的 C、G、E 均为电气端子"><i />电气</span>
      </div>
      <div className="library-results" key={query}>
        {groups.length === 0 && <div className="library-empty" data-testid="library-empty">未找到匹配的元件</div>}
        {groups.map(({ title, items }) => (
          <details open key={title}>
            <summary>{title}<span>{items.length}</span></summary>
            <div className="library-tiles">
              {items.map(({ type, label, symbol, capabilities }) => {
                const cap = kind === 'control' ? controlCapability(type) : undefined;
                const hint = tagHints[type] ?? (capabilities.measurement === 'sink' ? '放置后先点左侧输入，再点信号端口或导线。双击示波器查看波形。'
                  : type === 'Ammeter' ? '断开支路后串联接入，电流从正端流向负端为正。上方输出接示波器。'
                  : capabilities.measurement === 'differential' ? '将正负端接到被测节点，右侧输出接示波器。可测范围取决于仿真记录。'
                  : `拖动或点击放置${label}`);
                return (
                <button key={type} type="button" data-testid={`library-${type}`} className="library-tile"
                  data-preview={cap?.preview} data-wire={cap?.wire} data-standalone={cap?.standalone}
                  data-l0={cap?.l0} data-l1={cap?.l1} data-requires-trust={cap?.requiresTrust}
                  draggable={!disabled} onDragStart={event => {
                    event.dataTransfer.effectAllowed = 'copy';
                    event.dataTransfer.setData(COMPONENT_DRAG_TYPE, type);
                  }}
                  title={cap ? `${hint}\n${capabilityDescription(cap)}` : hint}
                  aria-pressed={activeType === type} disabled={disabled} onClick={() => onSelect(type)}>
                  <svg width="44" height="28" viewBox="0 0 44 28" stroke="currentColor" fill="none"
                    strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{symbol}</svg>
                  <span>{label}</span>
                  {cap && <small>{cap.requiresTrust ? '执行需授权' : cap.standalone ? '可独立运行'
                    : cap.preview ? '本地预览' : '运行未开放'}</small>}
                </button>
                );
              })}
            </div>
          </details>
        ))}
      </div>
    </section>
  );
}
