import { readFileSync } from 'node:fs';
import { legacyControllerInterface } from '../src/instanceInterface.js';
import { ensureDocumentView } from '../src/model.js';
import type { SchematicDocument } from '../src/types.js';

/** 线段命中用例依赖已保存的坐标，画布不再依据拓扑猜测布局。 */
export function wiredFixture() {
  const raw: SchematicDocument = JSON.parse(readFileSync(new URL(
    '../../../../tests/app/fixtures/a3/v06_buck_coupled/buck_coupled.ddec', import.meta.url), 'utf8'));
  const doc = ensureDocumentView(raw);
  doc.view!.components = {
    Vin: { x: 80, y: 180 }, Q1: { x: 200, y: 100 }, D1: { x: 320, y: 180, rotation: 270 },
    L1: { x: 420, y: 100 }, C1: { x: 520, y: 180 }, load: { x: 660, y: 180, rotation: 90 },
  };
  doc.view!.instances.ctrl_pi = { x: 480, y: 380, rotation: 180 };
  doc.view!.ports = { duty: { x: 200, y: 380 }, vout: { x: 780, y: 380 } };
  return doc;
}

export function explicitController() {
  const doc = wiredFixture();
  const pin = (instanceId: string, portId: string) => ({ instanceId, portId });
  doc.view!.controllerWiring = legacyControllerInterface(doc);
  doc.ports = [];
  doc.view!.ports = {};
  doc.components!.push({ id: 'P', type: 'PWM', switchFrequency: 100000 },
    { id: 'VM', type: 'MeasurementProbe' });
  doc.view!.components.P = { x: 220, y: 380, rotation: 270 };
  doc.view!.components.VM = { x: 850, y: 380, rotation: 180 };
  doc.connections = [
    { id: 'plus', from: pin('load', 'p'), to: pin('VM', 'p') },
    { id: 'minus', from: pin('C1', 'n'), to: pin('VM', 'n') },
    { id: 'sense', from: pin('VM', 'out'), to: pin('ctrl_pi', 'vout') },
    { id: 'input', from: pin('ctrl_pi', 'duty'), to: pin('P', 'in') },
    { id: 'gate', from: pin('P', 'out'), to: pin('Q1', 'drive') },
    { id: 'ref', from: pin('P', 'ref'), to: pin('Q1', 'n') },
  ];
  return doc;
}
