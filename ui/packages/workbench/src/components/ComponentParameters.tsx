import { useId, useState } from 'react';
import { createUpdateComponentPropsCommand, type CanvasCommand, type ComponentDecl } from '@ddea/canvas';
import { defaultGateVoltage, defaultThresholdVoltage, isSignalSource, sampleSignal, signalDefaults, validateSignal } from '../signals.js';
import { buckPwmFrequency, checkBuckFrequency } from '../workbenchState.js';
import { StudioDialog } from './StudioTools.js';
import { resistanceError } from '../resistance.js';

interface ParameterProps {
  component: ComponentDecl;
  fixedDrive?: boolean;
  dynamicDrive?: boolean;
  endTime?: number;
  resistanceDrive?: boolean;
  readOnly: boolean;
  onExecuteCommand: (command: CanvasCommand) => void;
}

type Draft = Record<string, string>;
type Caption = [name: string, unit?: string];

const values: Record<string, Caption> = {
  R: ['电阻', 'Ω'], L: ['电感', 'H'], C: ['电容', 'F'],
  Voltage: ['电压', 'V'], Current: ['电流', 'A'], Constant: ['常量值'],
};

const captions: Record<string, Caption> = {
  gateVoltage: ['高电平电压', 'V'], thresholdVoltage: ['栅射阈值 VGE(th)', 'V'],
  value: ['数值'], initialCurrent: ['初始电流', 'A'], initialVoltage: ['初始电压', 'V'],
  kp: ['比例增益 Kp'], ki: ['积分增益 Ki'], kd: ['微分增益 Kd'], filterRadS: ['微分滤波角频率', 'rad/s'],
  gain: ['增益'], tau: ['时间常数', 's'], bias: ['偏置'], initialIntegral: ['积分初值'],
  min: ['输出下限'], max: ['输出上限'], target: ['目标值'], initial: ['初始值'],
  lowerLimit: ['限幅下限'], upperLimit: ['限幅上限'],
  vin: ['输入电压', 'V'], l: ['电感', 'H'], c: ['电容', 'F'], rLoad: ['负载电阻', 'Ω'],
  duty: ['占空比'], switchingHz: ['开关频率', 'Hz'], switchFrequency: ['开关频率', 'Hz'],
  stepTime: ['阶跃时刻', 's'], initialValue: ['初始值'], finalValue: ['终值'], startTime: ['起始时刻', 's'],
  slope: ['斜率', '1/s'], amplitude: ['幅值'], frequency: ['频率', 'Hz'], phase: ['初相位', 'rad'],
  period: ['周期', 's'], pulseWidth: ['脉冲宽度', '%'], phaseDelay: ['相位延迟', 's'],
  num: ['分子系数'], den: ['分母系数'], signs: ['输入符号'], weights: ['输入权重'],
};

const listKeys = new Set(['num', 'den', 'signs', 'weights']);

function caption(type: string, key: string): Caption {
  if (key === 'value' && Object.hasOwn(values, type)) return values[type];
  if (key === 'gain' && type === 'VCCS') return ['跨导', 'A/V'];
  return captions[key];
}

export function parameterDraft(component: ComponentDecl): Draft {
  const draft: Draft = {};
  if (isSignalSource(component.type) || component.type === 'PWM') {
    for (const [key, fallback] of Object.entries(signalDefaults(component.type))) {
      draft[key] = String(component[key] ?? fallback);
    }
  } else {
    for (const key of Object.keys(captions)) {
      const value = component[key];
      if (typeof value === 'number' && !listKeys.has(key)) draft[key] = String(value);
      if (Array.isArray(value) && (key === 'num' || key === 'den')) draft[key] = value.join(', ');
    }
    if (component.type === 'IGBT' || component.type === 'Switch') draft.thresholdVoltage ??= String(defaultThresholdVoltage);
    if (component.type === 'Sum') {
      const weights = component.weights as Record<string, number> | undefined;
      const signs = Array.isArray(component.signs) ? component.signs : [];
      draft.bias ??= '0';
      draft[weights ? 'weights' : 'signs'] = [weights?.in1 ?? signs[0] ?? 1, weights?.in2 ?? signs[1] ?? 1].join(', ');
    }
  }
  return draft;
}

// 草稿保留负号、未完成的指数等中间输入；空项和非法系数不能静默变成零或被丢弃。
function decimal(text: string): number {
  const token = text.trim();
  return /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(token) ? Number(token) : NaN;
}

// 只提交数值真正变化的字段，不能把兼容旧工程的显示默认值写回模型。
export function parameterChanges(initial: Draft, draft: Draft, parsed: Record<string, unknown>) {
  const patch: Record<string, unknown> = {};
  for (const key of Object.keys(initial)) {
    if (draft[key] === initial[key]) continue;
    const before = initial[key].split(/[,，]/).map(decimal);
    const after = draft[key].split(/[,，]/).map(decimal);
    if (before.length !== after.length || before.some((value, i) => value !== after[i])) patch[key] = parsed[key];
  }
  return patch;
}

type Parsed = { patch: Record<string, unknown>; error: null } | { error: string; field?: string };

export function parseParameters(component: ComponentDecl, draft: Draft): Parsed {
  const patch: Record<string, number | number[]> = {};
  const { type } = component;
  for (const [key, text] of Object.entries(draft)) {
    const [name] = caption(type, key);
    if (listKeys.has(key)) {
      const list = text.split(/[,，]/).map(decimal);
      if (!list.every(Number.isFinite)) return { field: key, error: `${name}须为逗号分隔的有限数值，不能留空。` };
      if (key === 'signs' && (list.length !== 2 || list.some(v => Math.abs(v) !== 1))) {
        return { field: key, error: '请为两个输入分别填写 1（相加）或 -1（相减）。' };
      }
      if (key === 'weights' && list.length !== 2) return { field: key, error: '请分别填写两个输入的权重。' };
      patch[key] = list;
    } else {
      const value = decimal(text);
      if (!Number.isFinite(value)) return { field: key, error: `${name}须为有限数值。` };
      const positive = (key === 'value' && ['R', 'L', 'C'].includes(type))
        || ['filterRadS', 'tau', 'l', 'c', 'rLoad', 'switchingHz', 'switchFrequency', 'thresholdVoltage'].includes(key)
        || (type === 'BuckAveragePlant' && key === 'vin');
      if (positive && value <= 0) return { field: key, error: `${name}必须大于 0。` };
      if (key === 'duty' && type === 'BuckAveragePlant' && (value <= 0 || value >= 1)) {
        return { field: key, error: '平均模型的占空比必须大于 0 且小于 1。' };
      }
      patch[key] = value;
    }
  }
  if (patch.min >= patch.max) {
    return { error: '下限必须小于上限。' };
  }
  if (patch.lowerLimit > patch.upperLimit) return { error: '限幅下限不能大于上限。' };
  const { num, den } = patch;
  if (Array.isArray(den)) {
    if (den[0] === 0) return { field: 'den', error: '分母最高次项系数不能为 0。' };
    if (Array.isArray(num) && num.slice(0, Math.max(0, num.length - den.length)).some(v => v !== 0)) {
      return { field: 'num', error: '分子的阶数不能高于分母。' };
    }
  }
  if (Array.isArray(patch.weights)) {
    const [in1, in2] = patch.weights;
    return { error: null, patch: { ...patch, weights: { ...component.weights as object, in1, in2 } } };
  }
  const error = validateSignal({ ...component, ...patch });
  return error ? { error } : { patch, error: null };
}

function previewInterval(source: ComponentDecl): [number, number] {
  switch (source.type) {
    case 'Step': return [0, Number(source.stepTime) * 2 || 1];
    case 'Ramp': return [0, Number(source.startTime) * 2 || 1];
    case 'PulseGenerator': {
      const delay = Number(source.phaseDelay);
      const period = Number(source.period);
      return [Math.max(0, delay - period / 4), delay + 2 * period];
    }
    case 'SineWave': case 'TriangleWave': case 'Sawtooth': return [0, 2 / Number(source.frequency)];
    default: return [0, 1];
  }
}

function tick(value: number): string {
  const rounded = Number(value.toPrecision(4));
  return Number.isFinite(rounded) ? String(rounded) : value.toExponential(3);
}

function previewTimes(source: ComponentDecl, start: number, end: number): number[] {
  // 对齐边沿，避免等间隔采样遗漏极窄的脉冲。
  if (source.type === 'PulseGenerator') {
    const delay = Number(source.phaseDelay);
    const period = Number(source.period);
    const width = period * (Number(source.pulseWidth) / 100);
    return [start, delay, delay + width, delay + period, delay + period + width, end];
  }
  if (source.type === 'Step') return [start, Number(source.stepTime), end];
  if (source.type === 'Ramp') return [start, Number(source.startTime), end];
  if (source.type === 'Constant' || source.type === 'Clock') return [start, end];
  return Array.from({ length: 401 }, (_, i) => end * (i / 400));
}

function SignalPreview({ source }: { source: ComponentDecl }) {
  const [start, end] = previewInterval(source);
  const unavailable = <div className="parameter-note">数值超出波形预览范围。</div>;
  if (!Number.isFinite(end) || end <= start) return unavailable;
  const times = previewTimes(source, start, end);
  let samples: number[];
  try {
    samples = times.map((time, i) => {
      // 脉冲平台取区间中点，避免延迟时间远大于周期时边沿的舍入误差。
      const t = source.type === 'PulseGenerator' && i + 1 < times.length
        ? time + (times[i + 1] - time) / 2 : time;
      return sampleSignal(source, t);
    });
  } catch {
    return unavailable;
  }
  const low = Math.min(...samples);
  const high = Math.max(...samples);
  if (!Number.isFinite(high - low)) return unavailable;
  const stepped = source.type === 'Step' || source.type === 'PulseGenerator';
  const trace = samples.map((value, i) => {
    const x = 72 + (times[i] - start) / (end - start) * 460;
    const y = low === high ? 64 : 114 - (value - low) / (high - low) * 100;
    return `${i === 0 ? 'M' : stepped ? 'H' : 'L'}${x.toFixed(2)}${i && stepped ? 'V' : ' '}${y.toFixed(2)}`;
  }).join('');
  return (
    <figure className="parameter-preview">
      <figcaption>波形预览 <span>时间（s）</span></figcaption>
      <svg data-testid="signal-preview" role="img" aria-label={`信号波形，${tick(start)} 至 ${tick(end)} 秒`} viewBox="0 0 552 144">
        <path className="parameter-grid-lines" d="M72 14H532M72 64H532M72 114H532M72 14V114M187 14V114M302 14V114M417 14V114M532 14V114" />
        <g textAnchor="end">
          {low === high ? <text x="64" y="68">{tick(low)}</text> : <>
            <text x="64" y="18">{tick(high)}</text>
            <text x="64" y="118">{tick(low)}</text>
          </>}
        </g>
        <text x="72" y="136">{tick(start)}</text>
        <text x="302" y="136" textAnchor="middle">{tick(start + (end - start) / 2)}</text>
        <text x="532" y="136" textAnchor="end">{tick(end)}</text>
        <path className="parameter-trace" d={trace} />
      </svg>
    </figure>
  );
}

export function BuckPwmParameters({ frequency, gateVoltage = defaultGateVoltage, threshold = defaultThresholdVoltage, fixedDuty, modulation, driveProblem, onApply, onClose }: {
  frequency: number; gateVoltage?: number; threshold?: number; fixedDuty?: number; modulation?: string; driveProblem?: string;
  onApply: (hz: number, volts: number) => void; onClose: () => void;
}) {
  const [draft, setDraft] = useState(String(frequency));
  const [high, setHigh] = useState(String(gateVoltage));
  const voltage = decimal(high);
  const badVoltage = !Number.isFinite(voltage) || voltage < 0;
  const hz = decimal(draft);
  const problem = checkBuckFrequency(hz);
  const nearest = problem?.nearest;
  const errorId = useId();
  return <StudioDialog title="PWM 参数" onClose={onClose}>
    <form className="simulation-form" noValidate onSubmit={event => {
      event.preventDefault();
      if (!problem && !badVoltage) onApply(hz, voltage);
    }}>
      <label>开关频率（Hz）<input type="number" className="a3-input" data-testid="simulation-switch-frequency"
        min={buckPwmFrequency.min} max={buckPwmFrequency.max} step="any" value={draft}
        aria-invalid={!!problem} aria-describedby={problem ? errorId : undefined}
        onChange={event => setDraft(event.target.value)} /></label>
      {problem ? <div className="sev-error" id={errorId} role="alert">{problem.error}</div>
        : <div className="empty-hint">PWM 周期 {(1e6 / hz).toFixed(1)} µs。{driveProblem || (modulation
          ? `开环 · ${modulation}。周期起点采样，占空比限幅至 0～1。`
          : fixedDuty !== undefined
          ? `开环固定占空比 ${Number((fixedDuty * 100).toFixed(5))}%，双击接入的常量修改。`
          : 'PI 每周期采样一次。将阶跃、斜坡等数值信号接到输入端可替换 PI。')}</div>}
      <label>高电平电压（V）<input type="number" className="a3-input" data-testid="pwm-gate-voltage"
        min={0} step="any" value={high} aria-invalid={badVoltage} onChange={event => setHigh(event.target.value)} /></label>
      {badVoltage ? <div className="sev-error" role="alert">高电平电压须为非负有限数值。</div>
        : <div className="parameter-note">理想电压源：低电平 0 V，高电平 {voltage} V。正端接 IGBT 栅极 G，负端接发射极 E。</div>}
      {!badVoltage && voltage <= threshold && <div className="sev-error" role="status">高电平未超过 {threshold} V 阈值，IGBT 将保持关断。</div>}
      {nearest !== undefined && <button className="btn" type="button" data-testid="pwm-nearest"
        onClick={() => setDraft(String(nearest))}>使用最近可用频率：{Number(nearest.toFixed(3))} Hz</button>}
      <footer className="settings-actions">
        <button className="btn" type="button" data-testid="pwm-reset" onClick={() => { setDraft(String(buckPwmFrequency.default)); setHigh(String(defaultGateVoltage)); }}>恢复默认</button>
        <button className="btn" type="button" onClick={onClose}>取消</button>
        <button className="btn btn-primary" type="submit" data-testid="pwm-apply" disabled={!!problem || badVoltage}>应用</button>
      </footer>
    </form>
  </StudioDialog>;
}

export function ComponentParameters(props: ParameterProps) {
  const { component, readOnly } = props;
  const initial = parameterDraft(component);
  // 切换元件、撤销重做或进入只读时重建草稿；画布视图变化不应清空输入。
  const key = JSON.stringify([component.id, component.type, readOnly, initial]);
  return <ParameterForm key={key} {...props} initial={initial} />;
}

function ParameterForm({ component, fixedDrive, dynamicDrive, endTime, resistanceDrive, readOnly, onExecuteCommand, initial }: ParameterProps & { initial: Draft }) {
  const [draft, setDraft] = useState(initial);
  const errorId = useId();
  const keys = Object.keys(initial);
  const source = isSignalSource(component.type);
  if (!keys.length && !source) return null;

  let parsed: Parsed = fixedDrive && (Number(draft.value) < 0 || Number(draft.value) > 1)
    ? { field: 'value', error: '占空比须在 0 至 1 之间，例如 0.4 表示 40%。' }
    : parseParameters(component, draft);
  if (resistanceDrive && parsed.error === null) {
    const error = resistanceError({ ...component, ...parsed.patch }, endTime);
    if (error) parsed = { error };
  }
  const edited = keys.filter(key => draft[key] !== initial[key]);
  const dirty = edited.length > 0;
  const patch = parsed.error === null ? parameterChanges(initial, draft, parsed.patch) : {};
  const canApply = !readOnly && Object.keys(patch).length > 0;
  return (
    <form className="parameter-form" data-testid="component-parameters" onSubmit={event => {
      event.preventDefault();
      if (canApply) onExecuteCommand(createUpdateComponentPropsCommand(component.id,
        component.type === 'Switch' && 'thresholdVoltage' in patch ? { ...patch, type: 'IGBT' } : patch));
    }}>
      {keys.length > 0 && <div className="parameter-fields">
        {keys.map(key => {
          const [name, originalUnit] = caption(component.type, key);
          const unit = resistanceDrive && ['value', 'initialValue', 'finalValue', 'amplitude', 'bias'].includes(key) ? 'Ω'
            : resistanceDrive && key === 'slope' ? 'Ω/s' : originalUnit;
          const list = listKeys.has(key);
          const invalid = parsed.error !== null && (parsed.field ? parsed.field === key : edited.includes(key));
          return (
            <label key={key} className={list ? 'parameter-list' : undefined}>
              <span>{name}{unit && <small>{unit}</small>}</span>
              <input type="text" className="a3-input" data-parameter={key} disabled={readOnly}
                aria-invalid={invalid} aria-describedby={invalid ? errorId : undefined}
                value={draft[key]} onChange={event => setDraft({ ...draft, [key]: event.target.value })} />
            </label>
          );
        })}
      </div>}
      {fixedDrive && <div className="parameter-note">此常量直接控制 Buck 的 PWM 占空比，0.4 表示 40%。</div>}
      {resistanceDrive && <div className="parameter-note">每 100 ns 取一次阻值，整个仿真过程中必须大于 0 Ω。</div>}
      {dynamicDrive && <div className="parameter-note">PWM 每个开关周期开始时采样，占空比限幅到 0～1。0.4 表示 40%。</div>}
      {dynamicDrive && endTime !== undefined && Number(draft.stepTime) >= endTime &&
        <div className="sev-error">阶跃时刻不早于停止时间（{endTime} s），请提前阶跃或延长仿真时间。</div>}
      {component.type === 'PWM' && <div className="parameter-note">输入为占空比。理想电压源正负端之间输出 0 V 或设定的高电平电压。</div>}
      {'thresholdVoltage' in draft && <div className="parameter-note">理想 IGBT：栅极 G 相对发射极 E 的电压超过阈值时允许从 C 向 E 导通。{component.type === 'Switch' && '修改阈值后按 IGBT 保存。'}</div>}
      {('num' in draft || 'den' in draft) && <div className="parameter-note">按降幂排列，系数之间用逗号分隔。</div>}
      {'signs' in draft && <div className="parameter-note">按输入顺序填写 1（相加）或 -1（相减），用逗号分隔。</div>}
      {'weights' in draft && <div className="parameter-note">按输入顺序填写两个权重，用逗号分隔。</div>}
      {parsed.error !== null && <div id={errorId} data-testid="parameters-error" role="alert">{parsed.error}</div>}
      {source && parsed.error === null && <SignalPreview source={{ ...component, ...parsed.patch }} />}
      {keys.length > 0 && <div className="parameter-actions">
        <span className="parameter-note">{readOnly ? '只读' : canApply ? '修改尚未应用' : '支持科学计数法'}</span>
        <button className="btn" type="button" data-testid="parameters-reset" disabled={readOnly || !dirty}
          onClick={() => setDraft(initial)}>还原</button>
        <button className="btn btn-primary" type="submit" data-testid="parameters-apply" disabled={!canApply}>应用</button>
      </div>}
    </form>
  );
}
