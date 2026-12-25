import { useState, type ReactNode } from 'react';
import { COMPONENT_DRAG_TYPE } from '@ddea/canvas';
import './library.css';

interface ComponentLibraryProps {
  kind: 'circuit' | 'control';
  activeType: string | null;
  onSelect: (type: string) => void;
  disabled?: boolean;
}

function item(type: string, label: string, symbol: ReactNode, keywords = '') {
  return { type, label, symbol, keywords };
}

function block(text: string) {
  return <>
    <path d="M2 14h5m30 0h5M7 3h30v22H7z" />
    <text x="22" y="18" textAnchor="middle" fill="currentColor" stroke="none" fontSize="11" fontWeight="600">{text}</text>
  </>;
}

const shared = [
  { title: '仪表与调制', items: [
    item('Scope', '示波器', <><rect x="7" y="2" width="33" height="24" rx="3" /><path d="M2 6h5M2 11h5M2 17h5M2 22h5M11 15h5l4-8 5 14 4-8h7" /></>, '波形 测量 四通道'),
    item('PWM', 'PWM 调制', <path d="M2 22h3V6h4v16h6V6h8v16h5V6h12v16h2" />, '脉宽调制 开关频率 占空比 数值输入 电气输出 门极驱动 理想电压源 可控电压源'),
  ] },
  { title: '数值信号源', items: [
    item('Constant', '常量', <path d="M4 23h36M6 23V4m1 6h31" />, '常数 直流'),
    item('Step', '阶跃', <path d="M3 22h15V6h23" />, '阶跃信号'),
    item('Ramp', '斜坡', <path d="M3 23h9L39 5" />, '斜坡信号'),
    item('SineWave', '正弦波', <path d="M2 14C8 1 16 1 22 14s14 13 20 0" />, '正弦信号 sin'),
    item('PulseGenerator', '脉冲发生器', <path d="M2 22h5V6h9v16h11V6h9v16h6" />, '脉冲波 方波 矩形波'),
    item('TriangleWave', '三角波', <path d="M2 14 7 5l10 18L27 5l10 18 5-9" />),
    item('Sawtooth', '锯齿波', <path d="M2 22 19 5v17L36 5v17l6-6" />),
    item('Clock', '仿真时间', <><circle cx="22" cy="14" r="11" /><path d="M22 7v7l6 3" /></>, '时间信号'),
  ] },
];

const catalog = {
  circuit: [
    ...shared,
    { title: '基础元件', items: [
      item('R', '电阻', <path d="M2 14h6l3-6 5 12 6-12 6 12 5-12 3 6h6" />, 'resistor Ω'),
      item('VariableResistor', '可变电阻', <path d="M2 14h6l3-6 5 12 6-12 6 12 5-12 3 6h6M10 26L34 2m-8 1 8-1-1 8" />, '可调电阻 受控负载 Ω 阶跃'),
      item('L', '电感', <path d="M2 16h4a4 5 0 0 1 8 0 4 5 0 0 1 8 0 4 5 0 0 1 8 0 4 5 0 0 1 8 0h4" />, 'inductor 线圈'),
      item('C', '电容', <path d="M2 14h17m0-9v18m6-18v18m0-9h17" />, 'capacitor'),
      item('Ground', '接地', <path d="M22 2v13m-12 0h24m-20 5h16m-12 5h8" />, 'gnd 参考地'),
    ] },
    { title: '电源与受控源', items: [
      item('Voltage', '电压源', <><circle cx="22" cy="14" r="10" /><path d="M22 1v3m0 20v3m-3-17h6m-3-3v6m-3 5h6" /></>, '直流电压源'),
      item('Current', '电流源', <><circle cx="22" cy="14" r="10" /><path d="M22 1v3m0 20v3m0-7V8m-4 5 4-5 4 5" /></>, '直流电流源'),
      item('VCVS', '压控电压源', <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2m-3-16h6m-3-3v6m-3 4h6M2 14h8" />),
      item('VCCS', '压控电流源', <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2m0-6V9m-3 4 3-4 3 4M2 14h8" />),
      item('ControlledSource', '受控源', <path d="M22 1v2l12 11-12 11-12-11L22 3m0 22v2M2 14h8m-4-4 4 4-4 4m10-1 12-6" />),
    ] },
    { title: '半导体与测量', items: [
      item('IGBT', 'IGBT', <path d="M3 14h11m0-8v16m4-17v18m0-12 12-6V1m-12 16 12 6v4m-6-4 6 0-3-5" />, '绝缘栅双极型晶体管 开关管 功率管 栅极'),
      item('Switch', '开关（兼容）', <><path d="M2 16h9m4-1L31 5m2 11h9" /><circle cx="13" cy="16" r="2" /><circle cx="31" cy="16" r="2" /></>),
      item('Diode', '二极管', <path d="M2 14h13m0-9 14 9-14 9zm14 0V5m0 9h13" />),
      item('MOSFET', 'MOSFET', <path d="M4 14h11m0-8v16m4-18v5m0 3v4m0 3v5m0-17h11V1m-11 20h11v6M19 14h11v7m-6-10-5 3 5 3" />, '场效应管 功率管'),
      item('MeasurementProbe', '测量探针', <><path d="M3 8h12M3 20h12m18-6h8m-23 3 7-9" /><circle cx="23" cy="14" r="10" /></>, '电压测量'),
    ] },
  ],
  control: [
    ...shared,
    { title: '数学运算', items: [
      item('Gain', '增益', <path d="M2 14h8m0-11 25 11-25 11zm25 0h7M16 10v8m5-8-5 4 5 4" />, '放大 倍数'),
      item('Sum', '求和器', <><circle cx="22" cy="14" r="11" /><path d="M3 8h10M3 20h10m20-6h8M16 14h12m-6-6v12" /></>, '加法器 加减'),
      item('Saturation', '饱和限制', <path d="M4 22h10L30 6h10" />, '限幅器'),
      item('Comparator', '比较器', <path d="M2 8h8M2 20h8M10 2l26 12-26 12zm26 0h6M14 9h6m-3-3v6m-3 7h6" />),
    ] },
    { title: '控制器与模型', items: [
      item('PI', 'PI 控制器', block('PI'), '比例积分'),
      item('PID', 'PID 控制器', block('PID'), '比例积分微分'),
      item('TransferFn', '传递函数', block('G(s)')),
      item('StateSpace', '状态空间', block('A B')),
      item('BuckAveragePlant', 'Buck 平均模型', <path d="M2 13h3l9-7m0 7h2a3 4 0 0 1 6 0 3 4 0 0 1 6 0h14m-8 0v5m-5 0h10m-10 4h10m-5 0v4" />, '降压变换器'),
      item('CBlock', 'C-Block 自定义块', block('{ C }'), '代码'),
    ] },
    { title: '离散与触发', items: [
      item('UnitDelay', '单位延迟', block('z⁻¹'), '延时'),
      item('Hold', '零阶保持', <path d="M2 23h10v-6h10v-6h10V5h10" />, 'ZOH'),
      item('ADC', 'ADC 采样', block('ADC'), '模数转换'),
      item('ClockSource', '触发时钟', <path d="M2 21h7V7h8v14h8V7h8v14h9M5 11l4-4 4 4m8 0 4-4 4 4" />, '时钟源'),
      item('ISR', 'ISR 中断', block('ISR'), '中断服务'),
    ] },
  ],
};

const labels = new Map([...catalog.circuit, ...catalog.control].flatMap(group =>
  group.items.map(({ type, label }) => [type, label] as const),
));

export function componentLabel(type: string): string {
  return labels.get(type === 'ZOH' ? 'Hold' : type) ?? type;
}

export function filterLibrary(kind: ComponentLibraryProps['kind'], query: string) {
  const term = query.trim().toLowerCase();
  return catalog[kind].map(({ title, items }) => ({
    title,
    items: items.filter(({ label, type, keywords }) =>
      [label, type, keywords, title].some(value => value.toLowerCase().includes(term))),
  })).filter(group => group.items.length > 0);
}

export function ComponentLibrary(props: ComponentLibraryProps) {
  // 切换到另一种图时清空搜索、折叠和滚动状态。
  return <LibraryPanel key={props.kind} {...props} />;
}

function LibraryPanel({ kind, activeType, onSelect, disabled }: ComponentLibraryProps) {
  const [query, setQuery] = useState('');
  const groups = filterLibrary(kind, query);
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
              {items.map(({ type, label, symbol }) => (
                <button key={type} type="button" data-testid={`library-${type}`} className="library-tile"
                  draggable={!disabled} onDragStart={event => {
                    event.dataTransfer.effectAllowed = 'copy';
                    event.dataTransfer.setData(COMPONENT_DRAG_TYPE, type);
                  }}
                  title={type === 'Scope' ? '放置后先点左侧输入，再点信号端口或导线。双击示波器查看波形。' : `拖动或点击放置${label}`}
                  aria-pressed={activeType === type} disabled={disabled} onClick={() => onSelect(type)}>
                  <svg width="44" height="28" viewBox="0 0 44 28" stroke="currentColor" fill="none"
                    strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{symbol}</svg>
                  <span>{label}</span>
                </button>
              ))}
            </div>
          </details>
        ))}
      </div>
    </section>
  );
}
