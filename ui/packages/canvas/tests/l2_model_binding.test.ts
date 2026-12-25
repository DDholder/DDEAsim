import { describe, expect, it } from 'vitest';
import {
  CommandHistory,
  computeModelDigest,
  createEmptyDocument,
  createMoveNodeCommand,
  createUpdateComponentPropsCommand,
  getComponentTypeDescriptor,
  getDefaultL2Pins,
  isSwitchingDeviceType,
  resolveComponentPorts,
} from '../src/index.js';

describe('canvas L2 device model bindings and digest isolation', () => {
  it('preserves canonical Switch/Diode descriptors and adds MOSFET L2 alias', () => {
    expect(isSwitchingDeviceType('Switch')).toBe(true);
    expect(isSwitchingDeviceType('IGBT')).toBe(true);
    expect(isSwitchingDeviceType('Diode')).toBe(true);
    expect(isSwitchingDeviceType('MOSFET')).toBe(true);
    expect(isSwitchingDeviceType('R')).toBe(false);

    expect(getDefaultL2Pins('Switch')).toEqual(['D', 'G', 'S']);
    expect(getDefaultL2Pins('IGBT')).toEqual(['C', 'G', 'E']);
    expect(getDefaultL2Pins('Diode')).toEqual(['A', 'K']);
    expect(getDefaultL2Pins('MOSFET')).toEqual(['D', 'G', 'S']);

    const mosDesc = getComponentTypeDescriptor('MOSFET');
    expect(mosDesc?.ports.map((p) => p.portId)).toEqual(['p', 'n', 'drive']);
    const ports = resolveComponentPorts({ id: 'M1', type: 'MOSFET' });
    expect(ports.map((p) => p.port.portId)).toEqual(['p', 'n', 'drive']);
  });

  it('tracks l2Model/l2Config edits in model digest while view edits remain isolated', () => {
    const doc = createEmptyDocument('circuit', 'buck-l2-test');
    doc.components = [
      { id: 'Q1', type: 'Switch', p: 'in', n: 'sw', model: 'buck-model.json', drive: 'duty' },
    ];
    const history = new CommandHistory(doc);
    const d0 = computeModelDigest(history.getDocument());

    // View edit leaves digest intact
    const moveRes = history.pushCommand(
      createMoveNodeCommand('component', 'Q1', { x: 100, y: 100, rotation: 0 }, { x: 240, y: 160, rotation: 0 }),
    );
    expect(moveRes.modelChanged).toBe(false);
    expect(computeModelDigest(history.getDocument())).toBe(d0);

    // Binding L2 model config updates structural model digest
    const bindRes = history.pushCommand(
      createUpdateComponentPropsCommand('Q1', {
        l2Model: 'sic_mosfet_1200v.model.json',
        l2Config: {
          subckt: 'SIC_MOS_1200V',
          driveRef: 'S',
          rgOnOhm: 4.7,
          rgOffOhm: 2.2,
          vgsOnV: 18,
          vgsOffV: -4,
          tempC: 125,
          parasiticPolicy: 'keep',
          pinMap: { p: 'D', n: 'S', drive: 'G' },
        },
      }),
    );
    expect(bindRes.modelChanged).toBe(true);
    const d1 = computeModelDigest(history.getDocument());
    expect(d1).not.toBe(d0);
    expect(history.getDocument().components?.[0].l2Model).toBe('sic_mosfet_1200v.model.json');
    expect(history.getDocument().components?.[0].l2Config?.parasiticPolicy).toBe('keep');

    history.undo();
    expect(computeModelDigest(history.getDocument())).toBe(d0);
  });
});
