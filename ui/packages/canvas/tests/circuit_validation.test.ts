import { describe, expect, it } from 'vitest';
import {
  createEmptyDocument,
  validateCircuitDomain,
  validateSchematic,
  type SchematicDocument,
} from '../src/index.js';

describe('circuitValidation: electrical nets, ground, floating, voltage loops & power interface', () => {
  it('PWM 是两端理想电压源，正端接栅极，负端与发射极共用开关节点', () => {
    const buckDoc: SchematicDocument = {
      schemaVersion: '1.0',
      interfaceVersion: '1.0',
      projectId: 'buck-24v',
      kind: 'circuit',
      clocks: [{ clockId: 'sample', period: 0.00001 }],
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
          name: 'Output voltage',
          direction: 'output',
          kind: 'signal',
          dtype: 'double',
          width: 1,
          unit: 'V',
          clockId: 'sample',
          directInputs: [],
        },
      ],
      components: [
        { id: 'Vin', type: 'Voltage', p: 'in', n: '0', value: 24 },
        { id: 'Q1', type: 'Switch', p: 'in', n: 'sw', drive: 'duty' },
        { id: 'D1', type: 'Diode', p: '0', n: 'sw' },
        { id: 'L1', type: 'L', p: 'sw', n: 'out', value: 0.0001 },
        { id: 'C1', type: 'C', p: 'out', n: '0', value: 0.00022 },
        { id: 'load', type: 'R', p: 'out', n: '0', value: 12 },
        { id: 'mod', type: 'PWM', switchFrequency: 100000 },
      ],
      connections: [
        {
          id: 'c_duty',
          from: { instanceId: 'self', portId: 'duty' },
          to: { instanceId: 'mod', portId: 'in' },
        },
        {
          id: 'c_gate',
          from: { instanceId: 'mod', portId: 'out' },
          to: { instanceId: 'Q1', portId: 'drive' },
        },
        {
          id: 'c_ref',
          from: { instanceId: 'Q1', portId: 'n' },
          to: { instanceId: 'mod', portId: 'ref' },
        },
      ],
    };

    const res = validateCircuitDomain(buckDoc);
    expect(res.valid).toBe(true);
    expect(res.diagnostics).toHaveLength(0);

    // Check merged nets: '0', 'in', 'sw', 'out'
    expect(res.terminalToNet['Vin.n']).toBe('0');
    expect(res.terminalToNet['C1.n']).toBe('0');
    expect(res.terminalToNet['load.n']).toBe('0');
    expect(res.terminalToNet['Q1.n']).toBe(res.terminalToNet['L1.p']);
    expect(res.terminalToNet['L1.n']).toBe(res.terminalToNet['C1.p']);
    expect(res.terminalToNet['L1.n']).toBe(res.terminalToNet['load.p']);
    expect(res.terminalToNet['Q1.drive']).toBeDefined();
    expect(res.terminalToNet['Q1.drive']).toBe(res.terminalToNet['mod.out']);
    expect(res.terminalToNet['mod.ref']).toBe('sw');
    expect(res.terminalToNet['mod.out']).not.toBe('sw');
    expect(res.terminalToNet.duty).toBeUndefined();
    const direct = validateCircuitDomain({ ...buckDoc, connections: [{
      from: buckDoc.connections![0].from, to: buckDoc.connections![1].to,
    }] });
    expect(direct.diagnostics.map(d => d.code)).toEqual(['connection.kind']);
    expect(direct.terminalToNet['mod.out']).toBeUndefined();
    expect(direct.terminalToNet['Q1.n']).toBe('sw');
    const short = validateCircuitDomain({ ...buckDoc, connections: [...buckDoc.connections!, {
      from: { instanceId: 'mod', portId: 'out' }, to: { instanceId: 'Q1', portId: 'n' },
    }] });
    expect(short.diagnostics.map(d => d.code)).toContain('circuit.voltage_loop');
    expect(short.terminalToNet['Q1.drive']).toBe(short.terminalToNet['mod.ref']);
  });

  it('IGBT 的显式栅极节点和电压源按名称合并，不产生数值驱动', () => {
    const doc = { ...createEmptyDocument('circuit'), components: [
      { id: 'Q', type: 'IGBT', drive: 'gateNode', p: 'supply', n: '0' },
      { id: 'V', type: 'Voltage', p: 'supply', n: '0', value: 24 },
      { id: 'PWM1', type: 'PWM', switchFrequency: 5000, out: 'gateNode', ref: '0' },
    ] };
    expect(validateCircuitDomain(doc)).toMatchObject({ valid: true, terminalToNet: {
      'Q.drive': 'gateNode', 'PWM1.out': 'gateNode', 'PWM1.ref': '0', 'Q.n': '0', 'Q.p': 'supply',
    } });
  });

  it('merges explicit physical connections without complaining about multiple physical drivers', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('circuit', 'net-merge'),
      components: [
        { id: 'I1', type: 'Current', value: 1 },
        { id: 'I2', type: 'Current', value: 2 },
        { id: 'R1', type: 'R', value: 10 },
        { id: 'GND', type: 'Ground' },
      ],
      connections: [
        { from: { instanceId: 'I1', portId: 'p' }, to: { instanceId: 'R1', portId: 'p' } },
        { from: { instanceId: 'I2', portId: 'p' }, to: { instanceId: 'R1', portId: 'p' } },
        { from: { instanceId: 'I1', portId: 'n' }, to: { instanceId: 'GND', portId: 'gnd' } },
        { from: { instanceId: 'I2', portId: 'n' }, to: { instanceId: 'GND', portId: 'gnd' } },
        { from: { instanceId: 'R1', portId: 'n' }, to: { instanceId: 'GND', portId: 'gnd' } },
      ],
    };

    const res = validateCircuitDomain(doc);
    expect(res.valid).toBe(true);
    expect(res.terminalToNet['I1.p']).toBe(res.terminalToNet['I2.p']);
    expect(res.terminalToNet['I1.p']).toBe(res.terminalToNet['R1.p']);
    expect(res.terminalToNet['R1.n']).toBe('0');
  });

  it('detects missing ground, floating terminals, and floating islands', () => {
    const noGroundDoc: SchematicDocument = {
      ...createEmptyDocument('circuit', 'no-gnd'),
      components: [
        { id: 'V1', type: 'Voltage', p: 'a', n: 'b', value: 12 },
        { id: 'R1', type: 'R', p: 'a', n: 'b', value: 10 },
      ],
    };
    const noGndRes = validateCircuitDomain(noGroundDoc);
    expect(noGndRes.valid).toBe(false);
    expect(noGndRes.diagnostics.some((d) => d.code === 'circuit.missing_ground')).toBe(true);

    const floatingDoc: SchematicDocument = {
      ...createEmptyDocument('circuit', 'floating'),
      components: [
        { id: 'V1', type: 'Voltage', p: 'in', n: '0', value: 12 },
        { id: 'R1', type: 'R', p: 'in', n: '0', value: 10 },
        { id: 'R2', type: 'R', p: 'dangle1', n: '0', value: 10 },
        { id: 'R3', type: 'R', p: 'isoA', n: 'isoB', value: 10 },
        { id: 'R4', type: 'R', p: 'isoA', n: 'isoB', value: 20 },
      ],
    };
    const floatRes = validateCircuitDomain(floatingDoc);
    expect(floatRes.valid).toBe(false);
    expect(floatRes.diagnostics.some((d) => d.code === 'circuit.floating_terminal')).toBe(true);
    expect(floatRes.diagnostics.some((d) => d.code === 'circuit.floating_island')).toBe(true);
  });

  it('电压表接地不掩盖被测网络的悬空端子与孤岛', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('circuit'),
      components: [
        { id: 'R1', type: 'R', p: 'dangling', n: '0', value: 12 },
        { id: 'R2', type: 'R', p: 'a', n: 'b', value: 10 },
        { id: 'R3', type: 'R', p: 'b', n: 'a', value: 20 },
      ],
    };
    const before = validateCircuitDomain(doc);
    const measured = validateCircuitDomain({
      ...doc,
      components: [...doc.components!, { id: 'V1', type: 'MeasurementProbe', p: 'dangling', n: '0' },
        { id: 'V2', type: 'MeasurementProbe' }],
      connections: [
        { from: { instanceId: 'R2', portId: 'p' }, to: { instanceId: 'V2', portId: 'p' } },
        { from: { instanceId: 'R1', portId: 'n' }, to: { instanceId: 'V2', portId: 'n' } },
      ],
    });
    expect(measured.terminalToNet).toMatchObject({ 'V1.p': 'dangling', 'V2.p': 'a', 'V2.n': '0' });
    expect(measured.diagnostics).toEqual(before.diagnostics);
    expect(measured.diagnostics).toMatchObject([
      { code: 'circuit.floating_terminal', componentIds: ['R1'] },
      { code: 'circuit.floating_island', componentIds: ['R2', 'R3'] },
    ]);
  });

  it('只有电压表的网络不能被当作有效测点', () => {
    const checked = validateCircuitDomain({
      ...createEmptyDocument('circuit'),
      components: [{ id: 'V1', type: 'MeasurementProbe', p: 'x', n: '0' },
        { id: 'V2', type: 'MeasurementProbe', p: 'x', n: '0' }],
    });
    expect(checked.diagnostics).toMatchObject([
      { code: 'circuit.floating_terminal', componentIds: ['V1'] },
      { code: 'circuit.floating_terminal', componentIds: ['V2'] },
    ]);
  });

  it('detects shorted and parallel ideal voltage-source loops (circuit.voltage_loop)', () => {
    const shortedDoc: SchematicDocument = {
      ...createEmptyDocument('circuit', 'shorted-v'),
      components: [{ id: 'Vshort', type: 'Voltage', p: '0', n: '0', value: 5 }],
    };
    const shortRes = validateCircuitDomain(shortedDoc);
    expect(shortRes.valid).toBe(false);
    expect(shortRes.diagnostics.some((d) => d.code === 'circuit.voltage_loop')).toBe(true);
    expect(shortRes.errorComponentIds).toContain('Vshort');

    const parallelDoc: SchematicDocument = {
      ...createEmptyDocument('circuit', 'parallel-v'),
      components: [
        { id: 'V1', type: 'Voltage', p: 'bus', n: '0', value: 24 },
        { id: 'V2', type: 'Voltage', p: 'bus', n: '0', value: 12 },
        { id: 'R1', type: 'R', p: 'bus', n: '0', value: 10 },
      ],
    };
    const parRes = validateCircuitDomain(parallelDoc);
    expect(parRes.valid).toBe(false);
    const loopDiag = parRes.diagnostics.find((d) => d.code === 'circuit.voltage_loop');
    expect(loopDiag).toBeDefined();
    expect(loopDiag?.componentIds).toEqual(['V1', 'V2']);
  });

  it('并联电源中仅带正内阻的工程电源解除理想电压源约束', () => {
    const doc: SchematicDocument = {
      ...createEmptyDocument('circuit'),
      components: [
        { id: 'V1', type: 'Voltage', p: 'bus', n: '0', value: 24 },
        { id: 'V2', type: 'Voltage', p: 'bus', n: '0', value: 12, modelLevel: 'engineering', internalResistance: 0.5 },
      ],
    };
    expect(validateCircuitDomain(doc).valid).toBe(true);
    doc.components![1].internalResistance = 0;
    expect(validateCircuitDomain(doc).diagnostics.map(d => d.code)).toContain('circuit.voltage_loop');
  });

  it('blocks direct physical <-> signal wiring and accepts ControlledSource + MeasurementProbe', () => {
    const illegalCross: SchematicDocument = {
      ...createEmptyDocument('circuit', 'bad-cross'),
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
      ],
      components: [
        { id: 'V1', type: 'Voltage', p: 'in', n: '0', value: 24 },
        { id: 'R1', type: 'R', p: 'in', n: '0', value: 12 },
      ],
      connections: [
        {
          id: 'bad_wire',
          from: { instanceId: 'self', portId: 'duty' },
          to: { instanceId: 'R1', portId: 'p' },
        },
      ],
    };
    const badRes = validateSchematic(illegalCross);
    expect(badRes.valid).toBe(false);
    expect(badRes.diagnostics.some((d) => d.code === 'connection.kind')).toBe(true);

    // Explicit power-interface conversion via ControlledSource (VCVS) & MeasurementProbe
    const validBridge: SchematicDocument = {
      ...createEmptyDocument('circuit', 'good-bridge'),
      ports: [
        {
          portId: 'cmd',
          name: 'Command',
          direction: 'input',
          kind: 'signal',
          dtype: 'double',
          width: 1,
          unit: 'V',
          clockId: 'sample',
        },
        {
          portId: 'vout',
          name: 'Vout',
          direction: 'output',
          kind: 'signal',
          dtype: 'double',
          width: 1,
          unit: 'V',
          clockId: 'sample',
          directInputs: ['cmd'],
        },
      ],
      components: [
        { id: 'E1', type: 'VCVS', p: 'out', n: '0' },
        { id: 'R1', type: 'R', p: 'out', n: '0', value: 10 },
        { id: 'P1', type: 'MeasurementProbe', p: 'out', n: '0' },
      ],
      connections: [
        { from: { instanceId: 'self', portId: 'cmd' }, to: { instanceId: 'E1', portId: 'ctrl' } },
        { from: { instanceId: 'P1', portId: 'out' }, to: { instanceId: 'self', portId: 'vout' } },
      ],
    };
    const goodRes = validateSchematic(validBridge);
    expect(goodRes.valid).toBe(true);
  });
});
