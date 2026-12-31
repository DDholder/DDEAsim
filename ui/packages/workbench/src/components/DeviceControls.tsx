import { OPEN_LOOP_REPLAY_LABEL, type TimeWindowRange } from '@ddea/scope';
import { defaultDevice, type DeviceSettings } from '../simulation.js';

export function DeviceControls({ settings, onChange, busy, reason, selection, allowReplay = true, continuous }: {
  settings: DeviceSettings;
  onChange: (next: DeviceSettings) => void;
  busy: boolean;
  allowReplay?: boolean;
  continuous?: boolean;
  reason?: string;
  selection: TimeWindowRange | null;
}) {
  const change = (patch: Partial<DeviceSettings>) => onChange({ ...settings, ...patch });
  const replay = settings.kind === 'shortWindow';
  return (
    <fieldset className="a4-section device-controls" disabled={busy}>
      <div className="toolbar-group">
        <strong>L2 · ngspice 器件瞬态</strong>
        <select className="a3-input" aria-label="器件实验" value={settings.kind} data-testid="l2-kind"
          onChange={e => change({ kind: e.target.value as DeviceSettings['kind'] })}>
          {allowReplay && <option value="shortWindow">{continuous ? 'V2 联合仿真 · 开环短窗' : '开环短窗'}</option>}
          <option value="dpt">独立双脉冲 (DPT)</option>
        </select>
        {replay && <span className="badge badge-incomplete">{OPEN_LOOP_REPLAY_LABEL}</span>}
      </div>
      {replay && continuous ? <>
        <span className="empty-hint">适用于单高侧开关、二极管续流的 Buck。请将开关器件的开关状态、正向电感电流、输出对地电压接到示波器。运行时先生成 L1 完整记录，再从中提取门极沿和初态调用 ngspice。</span>
        <div className="toolbar-group">
          {([['originCommit', '预运行起点'], ['startCommit', '短窗起点'], ['endCommit', '短窗终点']] as const).map(([key, label]) => (
            <label key={key}>{label} <input type="number" className="a3-input" min="1" step="1" data-testid={`l2-${key}`}
              value={settings[key]} onChange={e => change({ [key]: e.target.value })} /></label>
          ))}
        </div>
        <span className="empty-hint">提交序号从 1 开始，时间取自实际记录。预运行至终点负载须恒定，观察段应包含开关沿。L2 驱动由器件卡指定，默认 MOSFET 卡不能代表 IGBT 特性。</span>
      </> : replay ? <>
        <span className="empty-hint">先运行 L1，再用实际开通指令、初态和等效负载计算短窗。默认 MOSFET 卡只重放通断沿，不代表 IGBT 的器件特性。预运行至短窗终点之间不能发生负载变化。</span>
        <div className="toolbar-group">
          {([['startUs', '起点'], ['endUs', '终点'], ['preRunUs', '预运行']] as const).map(([key, label]) => (
            <label key={key}>{label} (µs) <input type="number" className="a3-input" min="0" step="0.1"
              value={settings[key]} onChange={e => change({ [key]: e.target.value })} /></label>
          ))}
          {selection && <button type="button" className="btn" onClick={() => change({
            startUs: String(Math.round(selection.startTime * 1e7) / 10),
            endUs: String(Math.round(selection.endTime * 1e7) / 10),
          })}>采用框选区间</button>}
          <button type="button" className="btn" onClick={() => change({ startUs: defaultDevice.startUs,
            endUs: defaultDevice.endUs, preRunUs: defaultDevice.preRunUs })}>恢复短窗</button>
        </div>
      </> : <span className="empty-hint">独立测试器件卡中的双脉冲电路和驱动，不使用当前原理图的闭环参数。</span>}
      {!settings.cardPath.trim() && <label>换流条件（假设值） <select data-testid="l2-commutation" className="a3-input"
        value={settings.fastDrive ? 'fast' : 'slow'} onChange={e => change({ fastDrive: e.target.value === 'fast' })}>
        <option value="slow">慢驱动 · Rg 47 Ω / 外部回路 1 nH</option>
        <option value="fast">原参数对照 · Rg 5 Ω / 外部回路 5 nH（可能过压）</option>
      </select></label>}
      <label>器件卡 <input data-testid="l2-card-path" className="a3-input" value={settings.cardPath}
        placeholder="留空使用 TI CSD18543Q3A，或输入其他 P4 器件卡的绝对路径"
        onChange={e => change({ cardPath: e.target.value })} /></label>
      <div className="empty-hint" data-testid="l2-card-hint">
        {settings.cardPath.trim() ? '使用指定器件卡，实际模型以求解记录为准。' : <>
          默认使用 TI CSD18543Q3A（原厂模型 SLPM286，经 ngspice 兼容转换，未经实物校准）。
          续流采用同型号栅源短接对管。仅在未配置时运行 <code>.\configure_ti.ps1 -ModelPath &lt;原厂 CSD18543Q3A.LIB 路径&gt;</code>。
        </>}
        温度和驱动由器件卡指定。若要使用 DemoNMOS 演示模型，请输入包内 <code>fixtures\p4\double.json</code> 的绝对路径。
      </div>
      <label>求解器 <input data-testid="l2-spice-path" className="a3-input" value={settings.spicePath}
        placeholder="自动定位已配置的库，或输入官方 Win46 ngspice.dll 绝对路径"
        onChange={e => change({ spicePath: e.target.value })} /></label>
      {reason && !busy && <span className="sev-warning" data-testid="l2-reason">{reason}</span>}
    </fieldset>
  );
}
