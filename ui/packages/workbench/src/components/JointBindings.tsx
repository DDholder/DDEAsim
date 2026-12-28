import { useState } from 'react';
import type { SchematicDocument } from '@ddea/canvas';
import { circuitNodes, powerSwitch } from '../circuitExperiment.js';
import { adcInputs, gateNames, switchDrive } from '../hardwareDrive.js';
import { choice, number, pairs, replace } from './JointFields.js';
import { HardwareSettings } from './HardwareSettings.js';
import { JointSetup } from './JointSetup.js';
import {
  bindJointPort, couplingOf, jointDiagram, type Coupling, type JointDriver, type Measurement,
} from '../coupling.js';

type Props = { draft: SchematicDocument; ports?: unknown[]; set: (next: SchematicDocument) => void };

export function JointBindings({ draft, ports, set }: Props) {
  const [error, showError] = useState('');
  const config = couplingOf(draft);
  if (!config) return <p role="alert">无法编辑该版本的联合绑定，请检查工程文件。</p>;
  const projected = jointDiagram(draft, ports);
  const { measurements, drivers, continuous = [] } = config;
  const components = draft.components ?? [];
  const patch = (changes: Partial<Coupling>) => set({ ...draft, experiment: {
    ...draft.experiment, coupling: { ...config, ...changes },
  } });
  const nodes = pairs(circuitNodes(draft));
  const branches = pairs(components.filter(c => !['Ground', 'Mutual'].includes(c.type)).map(c => c.id));
  const inputs = pairs(draft.ports.filter(p => p.direction === 'input' && p.kind === 'signal').map(p => p.portId));
  const outputs = pairs(draft.ports.filter(p => p.direction === 'output' && p.kind === 'signal').map(p => p.portId));
  const removeDriver = (driver: JointDriver) => set({
    ...draft, components: components.map(item => {
      if (!gateNames(driver).includes(item.drive ?? '')) return item;
      const next = { ...item };
      delete next.drive;
      return next;
    }),
    experiment: { ...draft.experiment, coupling: { ...config, drivers: drivers.filter(d => d !== driver) } },
  });
  return <section data-testid="joint-bindings">
    <strong>控制与电路联合仿真</strong>
    <p>根端口将实际测量送入控制实例。控制命令经驱动送到开关。修改设置只影响下一版实验。</p>
    <JointSetup draft={draft} projected={projected} set={set} />
    <details open><summary>实例与根端口</summary>
      {projected.instances?.map(instance => <fieldset key={instance.instanceId} data-instance={instance.instanceId}>
        <legend>{instance.instanceId} · {instance.targetProjectId}</legend>
        <div className="settings-grid">
          {instance.ports?.map(port => {
            const input = port.direction === 'input';
            const connected = draft.connections?.filter(wire => {
              const peer = input ? wire.to : wire.from;
              return peer.instanceId === instance.instanceId && peer.portId === port.portId &&
                (input ? wire.from : wire.to).instanceId === 'self';
            }) ?? [];
            const value = connected.length ? (input ? connected[0].from : connected[0].to).portId : '';
            const available = draft.ports.filter(root => root.kind === port.kind && root.direction === (input ? 'output' : 'input') &&
              root.unit === port.unit && root.dtype === port.dtype && root.width === port.width);
            if (connected.length > 1) return <span key={port.portId}>{port.portId} 连接多条支路，请在画布单独改接。</span>;
            return choice(`${input ? '输入' : '输出'} ${port.portId}（${port.unit}）`,
              `joint-port-${instance.instanceId}-${port.portId}`, value, [['', '断开'], ...pairs(available.map(p => p.portId))], root => {
                try { set(bindJointPort(draft, instance.instanceId, port, root)); showError(''); }
                catch (error) { showError(error instanceof Error ? error.message : '请检查端口接线。'); }
              });
          })}
        </div>
        {!instance.ports?.length && <p>尚无可用的实例端口描述，请检查模板引用和控制预检诊断。</p>}
        {instance.relativePath.toLowerCase().endsWith('.ddea') && <button type="button" className="btn"
          data-testid={`joint-instance-remove-${instance.instanceId}`} onClick={() => {
            if (draft.pathOverrides?.some(row => row.path.split('/').includes(instance.instanceId))) {
              showError('请先处理该实例的路径参数覆盖。'); return;
            }
            set({ ...draft, instances: draft.instances?.filter(i => i.instanceId !== instance.instanceId),
              connections: draft.connections?.filter(w => w.from.instanceId !== instance.instanceId && w.to.instanceId !== instance.instanceId) });
            showError('');
          }}>移除实例及其接线，保留根端口</button>}
      </fieldset>)}
      {error && <div className="sev-error" role="alert">{error}</div>}
    </details>
    <details open><summary>测量与激励（{measurements.length}）</summary>
      {measurements.map((m, i) => {
        const change = (next: Measurement) => patch({ measurements: replace(measurements, i, next) });
        return <fieldset key={i} data-port-id={m.portId}>
          <legend>{m.portId}</legend>
          <div className="settings-grid">
            {choice('根输出端口', `joint-measurement-${i}`, m.portId, outputs, portId => change({ ...m, portId }))}
            {choice('输入来源', `joint-kind-${i}`, m.kind, [['voltage', '差分电压'], ['current', '支路电流'], ['stimulus', '外部激励']], kind =>
              change(kind === 'voltage' ? { kind, portId: m.portId, p: '', n: '0' } :
                kind === 'current' ? { kind, portId: m.portId, component: '', sign: 1 } : { kind: 'stimulus', portId: m.portId, initial: 0 }))}
            {m.kind === 'voltage' && <>
              {choice('正端节点', `joint-positive-${i}`, m.p, nodes, p => change({ ...m, p }))}
              {choice('负端节点', `joint-negative-${i}`, m.n, nodes, n => change({ ...m, n }))}
              <button className="btn" type="button" data-testid={`joint-reverse-${i}`}
                onClick={() => change({ ...m, p: m.n, n: m.p })}>交换正负端</button>
            </>}
            {m.kind === 'current' && <>
              {choice('支路元件', `joint-branch-${i}`, m.component, branches, component => change({ ...m, component }))}
              {choice('正方向', `joint-sign-${i}`, String(m.sign), [['1', '正端 → 负端'], ['-1', '负端 → 正端']],
                sign => change({ ...m, sign: sign === '1' ? 1 : -1 }))}
            </>}
            {m.kind === 'stimulus' && <>
              {number('初始值', `joint-initial-${i}`, m.initial, initial => change({ ...m, initial }))}
              {Array.isArray(m.changes) && m.changes.map((item, j) => <div key={j}>
                {number('时刻（s）', `joint-time-${i}-${j}`, item.time, time =>
                  change({ ...m, changes: replace(m.changes!, j, { ...item, time }) }))}
                {number('变化后数值', `joint-value-${i}-${j}`, item.value, value =>
                  change({ ...m, changes: replace(m.changes!, j, { ...item, value }) }))}
                <button type="button" className="btn" onClick={() =>
                  change({ ...m, changes: m.changes!.filter((_, index) => index !== j) })}>移除变化</button>
              </div>)}
              <button type="button" className="btn" onClick={() => {
                const before = Array.isArray(m.changes) ? m.changes : [];
                const time = (Number(draft.experiment?.endTime) + (before.at(-1)?.time ?? 0)) / 2;
                change({ ...m, changes: [...before, { time, value: m.initial }] });
              }}>添加变化</button>
            </>}
          </div>
          <button className="btn" type="button" onClick={() => patch({ measurements: measurements.filter((_, j) => i !== j) })}>移除绑定</button>
        </fieldset>;
      })}
      <button type="button" className="btn" data-testid="joint-add-measurement" onClick={() =>
        patch({ measurements: [...measurements, { portId: '', kind: 'stimulus', initial: 0 }] })}>添加测量或激励</button>
    </details>
    <details data-testid="joint-drivers"><summary>联合 PWM 与门极（{drivers.length}）</summary>
      {drivers.map((d, i) => {
        const analog = adcInputs(draft, measurements, d);
        const change = (next: JointDriver) => {
          const updated = replace(drivers, i, next);
          const low = next.mode === 'hardware' && next.lowDrive;
          if (d.mode !== 'hardware' || !d.lowDrive || low === d.lowDrive) return patch({ drivers: updated });
          set({ ...draft, experiment: { ...draft.experiment, coupling: { ...config, drivers: updated } },
            components: components.map(part => {
              if (part.drive !== d.lowDrive) return part;
              const copy = { ...part };
              if (low) copy.drive = low; else delete copy.drive;
              return copy;
            }),
          });
        };
        return <fieldset key={i}><legend>{d.id}</legend>
          <div className="settings-grid">
            {choice('占空比端口', `joint-duty-${i}`, d.dutyPort, inputs, dutyPort => change({ ...d, dutyPort }))}
            {choice('使能端口', `joint-enable-${i}`, d.enablePort ?? '', [['', '始终使能'], ...inputs],
              enablePort => { const next: JointDriver = { ...d, enablePort }; if (!enablePort) delete next.enablePort; change(next); })}
            {choice('调制方式', `joint-mode-${i}`, d.mode, [['synchronous', '同步 PWM'], ['ideal', '理想 PWM'], ['hardware', '硬件时序 · ADC / ISR']],
              mode => change(switchDrive(d, mode as JointDriver['mode'], analog)))}
            {number('载波频率（Hz）', `joint-frequency-${i}`, d.frequency, frequency => change({ ...d, frequency }))}
            {number('初始占空比', `joint-initial-duty-${i}`, d.initialDuty, initialDuty => change({ ...d, initialDuty }))}
          </div>
          {d.mode === 'hardware' && <HardwareSettings doc={draft} driver={d} index={i} analog={analog} onChange={change} />}
          <button type="button" className="btn" onClick={() => removeDriver(d)}>移除驱动与门极绑定</button>
        </fieldset>;
      })}
      <button type="button" className="btn" data-testid="joint-add-driver" onClick={() => {
        let n = drivers.length + 1;
        while (drivers.flatMap(gateNames).includes(`gate${n}`)) n++;
        patch({ drivers: [...drivers, { id: `gate${n}`, dutyPort: '', frequency: 100000, initialDuty: 0.5, mode: 'ideal' }] });
      }}>添加联合 PWM</button>
      {components.filter(powerSwitch).map(sw => choice(`${sw.id} 门极`, `joint-gate-${sw.id}`, sw.drive ?? '',
        [['', '断开'], ...pairs([...new Set(drivers.flatMap(gateNames))])], drive => set({ ...draft, components: components.map(c => {
          if (c.id !== sw.id) return c;
          const next = { ...c };
          if (drive) next.drive = drive; else delete next.drive;
          return next;
        }) })))}
    </details>
    <details data-testid="joint-continuous"><summary>连续反馈（{continuous.length}）</summary>
      <p>测量与命令须接入同一连续控制实例。两端口均使用连续标量电压信号。</p>
      {continuous.map((c, i) => <fieldset key={i}><legend>{c.id}</legend>
        <div className="settings-grid">
          <label>反馈支路标识<input className="a3-input" data-testid={`joint-continuous-id-${i}`} value={c.id}
            onChange={event => patch({ continuous: replace(continuous, i, { ...c, id: event.target.value }) })} /></label>
          {(['sensePort', 'commandPort', 'controlP', 'controlN', 'p', 'n'] as const).map(key =>
            choice(({ sensePort: '采集端口', commandPort: '命令端口', controlP: '测量正端', controlN: '测量负端', p: '驱动正端', n: '驱动负端' })[key],
              `joint-${key}-${i}`, c[key], key === 'sensePort' ? outputs : key === 'commandPort' ? inputs : nodes,
              value => patch({ continuous: replace(continuous, i, { ...c, [key]: value }) })))}
        </div>
        <button className="btn" type="button" data-testid={`joint-remove-continuous-${i}`}
          onClick={() => patch({ continuous: continuous.filter((_, index) => index !== i) })}>移除连续反馈</button>
      </fieldset>)}
      <button type="button" className="btn" data-testid="joint-add-continuous" onClick={() => {
        let n = continuous.length + 1;
        const used = [...continuous.map(c => c.id), ...components.map(c => c.id)];
        while (used.includes(`feedback${n}`)) n++;
        patch({ continuous: [...continuous, { id: `feedback${n}`, sensePort: '', commandPort: '',
          controlP: '', controlN: '0', p: '', n: '0' }] });
      }}>添加连续反馈</button>
    </details>
  </section>;
}
