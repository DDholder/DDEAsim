// 用已有原生程序在临时目录复核导出的联合模板。常规前端测试不构建或启动宿主。
// 指定 DDEA_CONTROL_TEMPLATE_CLI 后运行 node node_modules/vitest/vitest.mjs run --config vite.config.ts tests/controlTemplateNative.test.mjs
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { basename, join, resolve } from 'node:path';
import { describe, expect, it } from 'vitest';
import { createEmptyDocument } from '@ddea/canvas';
import { createCatalogComponent } from '../src/componentCatalog.js';
import { addPort, buildTemplate, connect, templateDraft } from '../src/controlTemplateModel.js';

const cli = process.env.DDEA_CONTROL_TEMPLATE_CLI;
const root = resolve('../../..');
const fixture = (name) => JSON.parse(readFileSync(join(root, 'tests/control/unified', name), 'utf8'));

function check(circuit, model) {
  const dir = mkdtempSync(join(root, 'target/uc31-template-'));
  const input = join(dir, 'circuit.ddec');
  const file = join(dir, basename(circuit.instances[0].relativePath));
  for (const resource of circuit.resources ?? []) {
    const name = basename(resource.relativePath);
    writeFileSync(join(dir, name), readFileSync(join(root, 'tests/control/unified/joint', name)), { flag: 'wx' });
  }
  circuit.experiment.endTime = Math.min(circuit.experiment.endTime, 20 * circuit.experiment.samplePeriod);
  writeFileSync(input, JSON.stringify(circuit), { flag: 'wx' });
  writeFileSync(file, JSON.stringify(model), { flag: 'wx' });
  const call = (...args) => {
    try {
      return JSON.parse(execFileSync(cli, args, { encoding: 'utf8', timeout: 20000, windowsHide: true }));
    } catch (err) {
      throw new Error(`原生校验失败 ${dir} ${err.stdout} ${err.stderr}`);
    }
  };
  const report = call('compile', input, '--target', 'L1', '--explain');
  expect(report.ok).toBe(true);
  expect(call('run', input, '--out', join(dir, 'run')).ok).toBe(true);
  return report.controlPlan;
}

describe.skipIf(!cli)('导出模板的原生联合编译与运行', () => {
  it('在空白画布放置 PI，由连续电路引用并覆盖参数', () => {
    const circuit = fixture('continuous/rc-pi.ddec');
    const doc = createEmptyDocument('control', circuit.instances[0].targetProjectId);
    doc.components = [createCatalogComponent(doc, 'PI', 'loop')];
    let d = addPort(addPort({ ...templateDraft(doc), continuous: true }, 'input'), 'output');
    d.ports[0].portId = 'e';
    d.ports[1].portId = 'u';
    d.exposed = ['kp'];
    d = connect(d, { componentId: 'loop', portId: 'in' }, { portId: d.ports[0].key });
    d = connect(d, { portId: d.ports[1].key }, { componentId: 'loop', portId: 'out' });
    const plan = check(circuit, buildTemplate(d));
    expect(plan.blocks[0]).toMatchObject({ clockId: 'continuous', parameters: { kp: 0.2 } });
  }, 30000);

  it('从空白图创建离散模板，真实块间抽取后保持', () => {
    const circuit = fixture('joint/m2.ddec');
    const doc = createEmptyDocument('control', circuit.instances[0].targetProjectId);
    doc.components = ['Sum', 'Gain', 'PI', 'Constant'].map((type, i) => createCatalogComponent(doc, type, 'u' + i));
    doc.components[0].signs = [1, -1];
    doc.components[3].value = 1;
    circuit.instances[0].overrides = { kp: 0.01, ki: 10 };
    let d = templateDraft(doc);
    d.exposed = ['kp', 'ki'];
    d.clocks = [...d.clocks, { clockId: 'slow', period: d.clocks[0].period * 2, microstep: 1 }];
    d.blocks[1].clock = 1;
    d.blocks[0].unit = d.blocks[1].unit = 'V';
    for (const p of circuit.ports) {
      d = addPort(d, p.direction === 'output' ? 'input' : 'output');
      Object.assign(d.ports.at(-1), { portId: p.portId, unit: p.unit });
    }
    const input = (id, portId = 'in') => ({ componentId: 'u' + id, portId });
    const output = id => input(id, 'out');
    const port = id => ({ portId: d.ports.find(p => p.portId === id).key });
    d = connect(d, input(0, 'in1'), port('reference'));
    d = connect(d, input(0, 'in2'), port('measurement'));
    d = connect(d, input(1), output(0), { kind: 'decimate', phase: 1, filter: 'boxcar' });
    d = connect(d, input(2), output(1));
    d = connect(d, port('duty'), output(2));
    d = connect(d, port('enable'), output(3));
    const plan = check(circuit, buildTemplate(d));
    expect(plan.routes.flatMap(r => r.transfer ?? [])).toEqual(expect.arrayContaining([
      { kind: 'hold' }, { kind: 'decimate', phase: 1, filter: 'boxcar' },
    ]));
  }, 30000);

  it('同一接口在两个实例中接受不同参数', () => {
    const plan = check(fixture('joint/dual.ddec'), buildTemplate(templateDraft(fixture('joint/dual-controller.ddea'))));
    expect(plan.blocks.filter(b => b.type === 'PI').map(b => b.parameters.kp)).toEqual([0.05, 0.08]);
  }, 30000);
});
