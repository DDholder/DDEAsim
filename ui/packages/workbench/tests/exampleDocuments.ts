import { ensureDocumentView, type SchematicDocument } from '@ddea/canvas';

// 仅供旧文件兼容性与分析用例使用，正式工作台从空白文档开始。
export function createDemoCircuitDocument(): SchematicDocument {
  return ensureDocumentView({
    schemaVersion: '1.0',
    interfaceVersion: '1.0',
    projectId: 'buck-coupled',
    kind: 'circuit',
    clocks: [{ clockId: 'sample', period: 1e-5 }],
    ports: [
      {
        portId: 'duty',
        name: 'Duty',
        direction: 'input',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: '1',
        clockId: 'sample',
      },
      {
        portId: 'vout',
        name: 'Output Voltage',
        direction: 'output',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: 'V',
        clockId: 'sample',
        directInputs: [],
      },
    ],
    instances: [
      {
        instanceId: 'ctrl_pi',
        targetProjectId: 'buck-pi',
        relativePath: 'buck_pi.ddea',
        interfaceVersion: '1.0',
        fidelity: 'L1',
        overrides: { kp: 0.01, ki: 10.0 },
        ports: [
          {
            portId: 'vout',
            name: 'Measured Voltage',
            direction: 'input',
            kind: 'signal',
            dtype: 'double',
            width: 1,
            unit: 'V',
            clockId: 'sample',
          },
          {
            portId: 'duty',
            name: 'Duty Command',
            direction: 'output',
            kind: 'signal',
            dtype: 'double',
            width: 1,
            unit: '1',
            clockId: 'sample',
            directInputs: ['vout'],
          },
        ],
      },
    ],
    connections: [
      {
        id: 'c_vout',
        from: { instanceId: 'self', portId: 'vout' },
        to: { instanceId: 'ctrl_pi', portId: 'vout' },
      },
      {
        id: 'c_duty',
        from: { instanceId: 'ctrl_pi', portId: 'duty' },
        to: { instanceId: 'self', portId: 'duty' },
      },
    ],
    components: [
      { id: 'Vin', type: 'Voltage', p: 'in', n: '0', value: 24 },
      { id: 'Q1', type: 'IGBT', p: 'in', n: 'sw', model: 'buck-model.json', drive: 'duty', thresholdVoltage: 5 },
      { id: 'D1', type: 'Diode', p: '0', n: 'sw', model: 'buck-model.json' },
      { id: 'L1', type: 'L', p: 'sw', n: 'out', value: 0.0001 },
      { id: 'C1', type: 'C', p: 'out', n: '0', value: 0.00022 },
      { id: 'load', type: 'R', p: 'out', n: '0', value: 12 },
      { id: 'GND', type: 'Ground', gnd: '0' },
    ],
    probes: [
      {
        probeId: 'p_vout',
        name: 'Output Voltage',
        unit: 'V',
        dtype: 'double',
        policy: 'commit',
        side: 'left',
      },
    ],
    experiment: {
      endTime: 0.02,
      switchFrequency: 100000,
      gateVoltage: 15,
      workload: { kind: 'buck-g1', mode: 'pi' },
    },
  });
}

export function createDemoControlDocument(includeAveragePlant = true): SchematicDocument {
  return ensureDocumentView({
    schemaVersion: '1.0',
    interfaceVersion: '1.0',
    projectId: 'buck-pi',
    kind: 'control',
    clocks: [
      { clockId: 'fast_pwm', period: 1e-5 },
      { clockId: 'outer_loop', period: 2e-4 },
    ],
    parameters: [
      { parameterId: 'kp', default: 0.01, min: 0, max: 1, unit: '1', visible: true },
      { parameterId: 'ki', default: 10, min: 0, max: 100, unit: '1', visible: true },
    ],
    ports: [
      {
        portId: 'vout',
        name: 'Vout',
        direction: 'input',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: 'V',
        clockId: 'fast_pwm',
      },
      {
        portId: 'duty',
        name: 'Duty',
        direction: 'output',
        kind: 'signal',
        dtype: 'double',
        width: 1,
        unit: '1',
        clockId: 'fast_pwm',
        directInputs: ['vout'],
      },
    ],
    components: [
      { id: 'PI1', type: 'PI', kp: 0.01, ki: 10, target: 12, bias: 0.5, clockId: 'fast_pwm' },
      ...(includeAveragePlant ? [{
        id: 'PlantL0',
        type: 'BuckAveragePlant',
        vin: 24,
        l: 0.0001,
        c: 0.00022,
        rLoad: 12,
        duty: 0.5,
        switchingHz: 100000,
        clockId: 'fast_pwm',
      }] : []),
    ],
    connections: [
      {
        id: 'sig_fb',
        from: { instanceId: 'self', portId: 'vout' },
        to: { instanceId: 'PI1', portId: 'in' },
      },
      {
        id: 'sig_cmd',
        from: { instanceId: 'PI1', portId: 'out' },
        to: { instanceId: 'self', portId: 'duty' },
      },
    ],
    probes: [
      {
        probeId: 'p_duty',
        name: 'Duty',
        unit: '1',
        dtype: 'double',
        policy: 'commit',
        side: 'right',
      },
    ],
  });
}
