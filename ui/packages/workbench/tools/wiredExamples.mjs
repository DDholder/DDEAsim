// 用编辑器自身的编译器生成发布示例，防止样例与画布采用两套网表规则。
import { createServer } from 'vite';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { createEmptyDocument } from '@ddea/canvas';
import assert from 'node:assert/strict';
const root = fileURLToPath(new URL('../', import.meta.url));
const dir = fileURLToPath(new URL('../../../../tests/app/fixtures/wired/', import.meta.url));
const server = await createServer({ root, configFile: false, server: { middlewareMode: true, hmr: false, watch: null },
  optimizeDeps: { noDiscovery: true, include: [] }, appType: 'custom' });
try {
  const { newWiredCircuit, freezeWired, wiredDiagram, wiredScopeIds } = await server.ssrLoadModule('/src/wiredCircuit.ts');
  await mkdir(dir, { recursive: true });
  let doc;
  const init = (id, endTime = 4e-5, samplePeriod = 1e-7, maxStep = 5e-7) => {
    doc = newWiredCircuit(createEmptyDocument('circuit', id));
    Object.assign(doc.experiment, { endTime, samplePeriod, maxStep });
    doc.view.zoom = 0.85;
  };
  const add = (id, type, x, y, settings = {}, rotation = 0, showMeasurements = false) => {
    doc.components.push({ id, type, ...settings });
    doc.view.components[id] = { x, y, rotation, ...(showMeasurements && { showMeasurements }) };
  };
  const part = (id, type, p, n, x, y, extra, rotation = 0, show = false) =>
    add(id, type, x, y, { p, n, ...(typeof extra === 'number' ? { value: extra } : extra) }, rotation, show);
  const wire = (a, port, b, pin) => doc.connections.push({ id: 'w' + doc.connections.length,
    from: { instanceId: a, portId: port }, to: { instanceId: b, portId: pin } });
  const probe = (id, x, y, a, p, b, n) => {
    add(id, 'MeasurementProbe', x, y);
    wire(a, p, id, 'p');
    wire(b, n, id, 'n');
  };
  const scope = (id, x, y, sources) => {
    add(id, 'Scope', x, y, { inputCount: sources.length });
    sources.forEach(([a, pin = 'out'], i) => wire(a, pin, id, 'in' + (i + 1)));
  };
  const save = async () => {
    const frozen = freezeWired(doc);
    const restored = JSON.parse(JSON.stringify(frozen));
    assert.deepEqual(JSON.parse(JSON.stringify(freezeWired(restored))), restored);
    assert.deepEqual(wiredScopeIds(wiredDiagram(restored)), wiredScopeIds(doc));
    await writeFile(dir + doc.projectId + '.ddec', JSON.stringify(frozen, null, 2) + '\n');
    console.log(doc.projectId, frozen.experiment.measurementPlan.channels.length);
  };
  for (const rc of [false, true]) {
    init(rc ? 'gate_rc' : 'high_side_pwm', rc ? 1e-6 : 4e-5, rc ? 1e-9 : 1e-7, rc ? 5e-9 : 5e-7);
    part('Uref', 'Voltage', 'e', '0', 130, 470, 24);
    part('Vin', 'Voltage', 'v', 'e', 130, 280, 12);
    part('Load', 'R', 'v', 'c', 310, 180, 12, 90);
    part('Q1', 'IGBT', 'c', 'e', 530, 210, { gate: 'g', thresholdVoltage: 5 }, 0, true);
    add('GND', 'Ground', 130, 570);
    add('Duty', 'Constant', 285, 460, { value: 0.333 });
    part('PWM1', 'PWM', rc ? 'drive' : 'g', 'e', 480, 460,
      { gateVoltage: 15, lowVoltage: 0, switchFrequency: 1e5, tickPeriod: 1e-7 }, 0, true);
    wire('Duty', 'out', 'PWM1', 'in');
    if (rc) {
      part('Rg', 'R', 'drive', 'g', 660, 380, 10, 90);
      part('Cge', 'C', 'g', 'e', 765, 435, { value: 1e-8, initialVoltage: 0 });
    }
    probe('VGE', 790, 235, 'Q1', 'drive', 'Q1', 'n');
    probe('VG', 810, 555, 'Q1', 'drive', 'GND', 'gnd');
    scope('Scope1', 1050, 255, [['PWM1', 'commandDuty'], ['PWM1', 'appliedDuty'], ['VGE'], ['Q1', 'gateState']]);
    scope('Scope2', 1050, 535, [['VG'], ['Q1', 'current']]);
    await save();
  }
  init('divider', 1e-3, 1e-5, 1e-5);
  part('Vin', 'Voltage', 'a', '0', 130, 320, 12);
  part('R1', 'R', 'a', 'b', 280, 175, 12, 90);
  part('R2', 'R', 'b', '0', 430, 320, 12);
  part('E1', 'VCVS', 'out', '0', 710, 360, { value: 1, controlP: 'b', controlN: '0' });
  part('R3', 'R', 'out', '0', 880, 360, 12);
  add('GND', 'Ground', 430, 500);
  probe('U1', 560, 110, 'R2', 'p', 'R2', 'n');
  probe('U2', 950, 200, 'R3', 'p', 'R3', 'n');
  scope('Scope1', 1120, 155, [['U1'], ['U2']]);
  await save();
  init('energy', 1e-3, 1e-5, 1e-5);
  part('Vin', 'Voltage', 'a', '0', 145, 260, 12, 0, true);
  part('A1', 'Ammeter', 'a', 'b', 310, 135, {}, 90);
  part('R1', 'R', 'b', '0', 455, 260, 12);
  add('GND', 'Ground', 455, 405);
  probe('U1', 520, 85, 'R1', 'p', 'R1', 'n');
  add('Pload', 'PowerMeter', 710, 165);
  wire('A1', 'out', 'Pload', 'current');
  wire('U1', 'out', 'Pload', 'voltage');
  add('Energy', 'EnergyMeter', 890, 150);
  wire('Pload', 'out', 'Energy', 'power');
  add('Pin', 'PowerMeter', 680, 380, { sign: -1 });
  probe('Uin', 415, 505, 'Vin', 'p', 'Vin', 'n');
  wire('Uin', 'out', 'Pin', 'voltage');
  wire('Vin', 'current', 'Pin', 'current');
  add('System', 'SystemAnalysis', 950, 375);
  wire('Pin', 'out', 'System', 'input');
  wire('Pload', 'out', 'System', 'load');
  scope('Scope1', 1100, 115, [['Pload'], ['Energy']]);
  await save();
  for (const closed of [true, false]) {
    init(closed ? 'closed_loop_buck' : 'buck_step', 0.001, 2e-7, 5e-7);
    part('Vin', 'Voltage', 'in', '0', 120, 320, 24);
    part('Q1', 'IGBT', 'in', 'sw', 365, 200, { gate: 'g', thresholdVoltage: 5 }, 0, true);
    part('D1', 'Diode', '0', 'sw', 515, 340, {});
    part('L1', 'L', 'sw', 'out', 665, 200, { value: 5e-4, initialCurrent: 0.05 }, 0, true);
    part('C1', 'C', 'out', '0', 845, 335, { value: 0.00022, initialVoltage: 12 });
    part('Load', 'VariableResistor', 'out', '0', 1030, 335);
    add('GND', 'Ground', 515, 465);
    add('LoadStep', 'Step', 1190, 350, { stepTime: 0.0005, initialValue: 240, finalValue: 10, unit: 'Ω' });
    wire('LoadStep', 'out', 'Load', 'resistance');
    part('PWM1', 'PWM', 'g', 'sw', 535, 610, { switchFrequency: 100000, gateVoltage: 15, lowVoltage: 0 }, 0, true);
    probe('Vout', 880, 85, 'C1', 'p', 'C1', 'n');
    probe('VGE', 725, 505, 'Q1', 'drive', 'Q1', 'n');
    if (closed) {
      add('Ref', 'Constant', 95, 610, { value: 12, unit: 'V' });
      add('Error', 'Sum', 230, 610, { signs: [1, -1] });
      add('PI1', 'PI', 365, 610, { kp: 0.01, ki: 10, initial: 0.5, min: 0, max: 0.95, samplePeriod: 1e-5 });
      wire('Ref', 'out', 'Error', 'in1');
      wire('Vout', 'out', 'Error', 'in2');
      wire('Error', 'out', 'PI1', 'in');
      wire('PI1', 'out', 'PWM1', 'in');
    } else {
      add('Duty', 'Step', 285, 610, { stepTime: 0.00025, initialValue: 0.5, finalValue: 0.55 });
      wire('Duty', 'out', 'PWM1', 'in');
    }
    scope('Scope1', 1160, 135, [['Vout'], ['L1', 'current']]);
    scope('Scope2', 1010, 610, [['PWM1', 'commandDuty'], ['PWM1', 'appliedDuty'], ['VGE'], ['Q1', 'gateState']]);
    await save();
  }
  const ports = ['input','output'].map(direction => ({ portId: direction, name: direction === 'input' ? '输入' : '输出',
    kind: 'signal', direction, dtype: 'double', unit: 'V', width: 1, clockId: 'sample',
    ...(direction === 'output' && { directInputs: ['input'] }) }));
  init('cell', 1e-4, 1e-6, 1e-6);
  doc.ports = ports;
  add('Buffer', 'Hold', 250, 110, { initialValue: 0, samplePeriod: 1e-5 });
  part('V1', 'ControlledVoltage', 'p', '0', 390, 285);
  part('R1', 'R', 'p', '0', 580, 285, 12);
  add('GND', 'Ground', 480, 410);
  probe('Sense', 680, 145, 'R1', 'p', 'R1', 'n');
  wire('self','input','Buffer','in');
  wire('Buffer','out','V1','in');
  wire('Sense','out','self','output');
  scope('LocalScope', 900, 290, [['Sense']]);
  await save();
  init('two_cells', 1e-4, 1e-6, 1e-6);
  part('Uref', 'Voltage', 'ref', '0', 120, 500, 1);
  part('Rref', 'R', 'ref', '0', 380, 500, 12);
  add('GND', 'Ground', 255, 620);
  doc.view.instancePorts = { A: ports, B: ports };
  for (const [id, y, value] of [['A', 140, 6], ['B', 355, 12]]) {
    doc.instances.push({ instanceId: id, targetProjectId: 'cell', relativePath: 'cell.ddec',
      interfaceVersion: '1.0', fidelity: 'L1', overrides: {} });
    doc.view.instances[id] = { x: 420, y, rotation: 0 };
    add('Source' + id, 'Constant', 130, y, { value, unit: 'V' });
    wire('Source' + id, 'out', id, 'input');
  }
  scope('Scope1', 780, 240, [['A', 'output'], ['B','output']]);
  await save();

  // 触发后 0.1 µs 锁存，0.3 µs 就绪，1.1 µs 写回。PWM 在下一载波周期装载新占空比。
  init('adc_isr_pwm', 4e-5, 5e-8, 5e-7);
  add('Command', 'Step', 105, 205, { stepTime: 15e-6, initialValue: 0.6, finalValue: 0.35, unit: 'V' });
  part('Vin', 'ControlledVoltage', 'vin', '0', 280, 205);
  part('Rin', 'R', 'vin', '0', 460, 205, 1000);
  add('GND', 'Ground', 460, 335);
  wire('Command', 'out', 'Vin', 'in');
  probe('Sense', 565, 100, 'Rin', 'p', 'Rin', 'n');
  add('Clock1', 'ClockSource', 115, 490, { samplePeriod: 1e-5, samplePhase: 0 });
  add('ADC1', 'ADC', 300, 490, { triggerMode: 'wired', windowTime: 1e-7, conversionTime: 2e-7,
    bits: 8, lowerLimit: 0, upperLimit: 1, initialValue: 0 });
  add('Scale', 'Gain', 490, 490, { gain: 1, outputUnit: '1', samplePeriod: 1e-5, samplePhase: 3e-7 });
  add('ISR1', 'ISR', 685, 490, { triggerMode: 'wired', writeDelay: 8e-7, initialValue: 0 });
  part('PWM1', 'PWM', 'drive', '0', 890, 490, { triggerMode: 'wired', switchFrequency: 1e5,
    tickPeriod: 1e-7, gateVoltage: 15, lowVoltage: 0 }, 0, true);
  part('Load', 'R', 'drive', '0', 1080, 490, 1000);
  probe('Vdrive', 1040, 310, 'Load', 'p', 'Load', 'n');
  wire('Clock1', 'trig', 'ADC1', 'trig');
  wire('Sense', 'out', 'ADC1', 'in');
  wire('ADC1', 'out', 'Scale', 'in');
  wire('Scale', 'out', 'ISR1', 'in');
  wire('ADC1', 'ready', 'ISR1', 'trig');
  wire('ISR1', 'out', 'PWM1', 'in');
  scope('Sampling', 785, 145, [['Sense'], ['ADC1'], ['ISR1']]);
  scope('Modulation', 1200, 150, [['PWM1', 'commandDuty'], ['PWM1', 'appliedDuty'], ['Vdrive']]);
  await save();

  // 负载由 12 Ω 降至 4 Ω。超过 2 A 时关断电压源并锁存，真实 G−E 电压经 Rg、Cge 放电。
  init('overcurrent_protection', 10e-6, 1e-8, 5e-9);
  part('Vin', 'Voltage', 'bus', '0', 100, 270, 12);
  part('A1', 'Ammeter', 'bus', 'feed', 270, 140, {}, 90);
  part('Rload', 'VariableResistor', 'feed', 'c', 475, 140, {}, 90);
  part('Q1', 'IGBT', 'c', '0', 710, 140, { gate: 'g', thresholdVoltage: 5 }, 0, true);
  add('GND', 'Ground', 100, 410);
  add('LoadStep', 'Step', 470, 300, { stepTime: 5e-6, initialValue: 12, finalValue: 4, unit: 'Ω' });
  wire('LoadStep', 'out', 'Rload', 'resistance');
  const sample = { samplePeriod: 1e-7, samplePhase: 0 };
  add('HoldEnable', 'UnitDelay', 130, 655, { ...sample, initialValue: 1 });
  add('Limit', 'Gain', 130, 515, { ...sample, gain: 2.1, bias: -0.1, outputUnit: 'A' });
  add('Permit', 'Comparator', 335, 515, { ...sample, outputMode: 'numeric' });
  wire('Permit', 'out', 'HoldEnable', 'in');
  wire('HoldEnable', 'out', 'Limit', 'in');
  wire('Limit', 'out', 'Permit', 'in1');
  wire('A1', 'out', 'Permit', 'in2');
  add('Duty', 'Constant', 520, 655, { value: 1 });
  part('PWM1', 'PWM', 'drive', '0', 655, 515, { triggerMode: 'wired', gateVoltage: 15, lowVoltage: 0,
    switchFrequency: 1e5 }, 0, true);
  wire('Permit', 'out', 'PWM1', 'enable');
  wire('Duty', 'out', 'PWM1', 'in');
  part('Rg', 'R', 'drive', 'g', 835, 455, 10, 90);
  part('Cge', 'C', 'g', '0', 955, 520, { value: 1e-8, initialVoltage: 0 });
  probe('VGE', 940, 275, 'Q1', 'drive', 'Q1', 'n');
  scope('Protection', 1180, 155, [['A1'], ['Limit'], ['Permit']]);
  scope('Gate', 1180, 420, [['PWM1', 'gateState'], ['VGE'], ['Q1', 'gateState']]);
  await save();

  // 复用原板元件的位号、器件参数和坐标。门极改为四个浮动电源，跨相共用显式占空比输入。
  const board = JSON.parse(await readFile(new URL('../../../../tests/pcb/studies/eka-buck.ddec', import.meta.url), 'utf8'));
  init('eka-buck-2phase', 8e-5, 1e-7, 5e-8);
  doc.view.viewport = board.view.viewport;
  add('Duty', 'Constant', 750, 65, { value: 0.5 });
  for (const { id, type, p, n, drive, ...params } of board.components) {
    const { x, y, rotation } = board.view.components[id];
    if (type === 'MOSFET') {
      const gate = 'g' + id.slice(1);
      const phase = id.startsWith('Q2') ? 0.5 : 0;
      part(id, type, p, n, x, y, { ...params, gate, thresholdVoltage: 5 }, rotation, true);
      part(drive, 'PWM', gate, n, phase ? 1410 : 100, y - 60,
        { triggerMode: 'wired', switchFrequency: 250000, phase, inverted: id.endsWith('2'), gateVoltage: 12,
          lowVoltage: 0 }, 0, true);
      wire('Duty', 'out', drive, 'in');
    } else part(id, type, p, n, x, y, params, rotation, type === 'L');
  }
  add('GND', 'Ground', 690, 665);
  probe('Vout', 760, 230, 'J4', 'p', 'J4', 'n');
  scope('Output', 1560, 270, [['Vout'], ['L101', 'current'], ['L201', 'current']]);
  scope('Switches', 1560, 525, ['Q101', 'Q102', 'Q201', 'Q202'].map(id => [id, 'gateState']));
  await save();
} finally { await server.close(); }
